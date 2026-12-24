//! Le pavé du code vu sur une capture. iOS 26.6 n'écrit pas dans son journal que le pavé s'ouvre (SE EA201E et 23A01E,
//! 2026-12-24) : on déclarait « iOS attend un doigt » devant un pavé ouvert. Les touches n'apparaissent pas sur une
//! capture, mais la ligne de 4 ou 6 ronds, si : même taille, même écart, centrée. Vides, rien n'est encore tapé.

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Champ {
    Vide,
    /// des chiffres y sont déjà : un code tapé par-dessus partirait de travers
    Entame,
}

struct Rond {
    x: f64,
    y: f64,
    l: f64,
    creux: bool,
}

pub fn champ(img: &image::RgbImage) -> Option<Champ> {
    let (l, h) = (img.width() as usize, img.height() as usize);
    if l < 200 || h < 300 {
        return None;
    }
    let (haut, bas) = (h * 12 / 100, h * 60 / 100);
    let hz = bas - haut;
    let gris: Vec<i64> = (haut..bas)
        .flat_map(|y| (0..l).map(move |x| (x, y)))
        .map(|(x, y)| {
            let p = img.get_pixel(x as u32, y as u32).0;
            (p[0] as i64 * 3 + p[1] as i64 * 6 + p[2] as i64) / 10
        })
        .collect();
    // écart à la moyenne du voisinage : les ronds se lisent sur un fond clair comme sur un fond sombre
    let mut somme = vec![0i64; (l + 1) * (hz + 1)];
    for y in 0..hz {
        let mut ligne = 0;
        for x in 0..l {
            ligne += gris[y * l + x];
            somme[(y + 1) * (l + 1) + x + 1] = somme[y * (l + 1) + x + 1] + ligne;
        }
    }
    let r = l * 4 / 100;
    let mut encre = vec![false; l * hz];
    for y in 0..hz {
        let (y0, y1) = (y.saturating_sub(r), (y + r + 1).min(hz));
        for x in 0..l {
            let (x0, x1) = (x.saturating_sub(r), (x + r + 1).min(l));
            let s = somme[y1 * (l + 1) + x1] + somme[y0 * (l + 1) + x0] - somme[y0 * (l + 1) + x1] - somme[y1 * (l + 1) + x0];
            encre[y * l + x] = (gris[y * l + x] - s / ((y1 - y0) * (x1 - x0)) as i64).abs() > 22;
        }
    }
    let mut ronds = Vec::new();
    let mut vu = vec![false; l * hz];
    let mut pile = Vec::new();
    for depart in 0..l * hz {
        if !encre[depart] || vu[depart] {
            continue;
        }
        vu[depart] = true;
        pile.push(depart);
        let (mut x0, mut x1, mut y0, mut y1, mut n) = (l, 0, hz, 0, 0usize);
        while let Some(i) = pile.pop() {
            let (x, y) = (i % l, i / l);
            (x0, x1, y0, y1, n) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y), n + 1);
            for vy in y.saturating_sub(1)..(y + 2).min(hz) {
                for vx in x.saturating_sub(1)..(x + 2).min(l) {
                    let v = vy * l + vx;
                    if encre[v] && !vu[v] {
                        vu[v] = true;
                        pile.push(v);
                    }
                }
            }
        }
        let (rl, rh) = ((x1 - x0 + 1) as f64, (y1 - y0 + 1) as f64);
        let (part, plein) = (rl / l as f64, n as f64 / (rl * rh));
        if !(0.022..0.065).contains(&part) || !(0.85..1.18).contains(&(rl / rh)) {
            continue;
        }
        let creux = !encre[(y0 + y1) / 2 * l + (x0 + x1) / 2] && plein < 0.6;
        // un disque plein remplit π/4 de son carré
        if creux || (0.7..0.88).contains(&plein) {
            ronds.push(Rond { x: (x0 + x1) as f64 / 2.0 / l as f64, y: (y0 + y1) as f64 / 2.0, l: rl, creux });
        }
    }
    for modele in &ronds {
        let mut ligne: Vec<&Rond> =
            ronds.iter().filter(|r| (r.y - modele.y).abs() <= modele.l * 0.12 && (r.l / modele.l - 1.0).abs() < 0.12).collect();
        if !matches!(ligne.len(), 4 | 6) {
            continue;
        }
        ligne.sort_by(|a, b| a.x.total_cmp(&b.x));
        let ecart = (ligne[ligne.len() - 1].x - ligne[0].x) / (ligne.len() - 1) as f64;
        let centre = (ligne[ligne.len() - 1].x + ligne[0].x) / 2.0;
        let regulier = ligne.windows(2).all(|p| ((p[1].x - p[0].x) / ecart - 1.0).abs() < 0.06);
        // une rangée d'icônes ou de touches est bien plus espacée
        if regulier && (centre - 0.5).abs() < 0.02 && ecart < 0.14 {
            return Some(if ligne.iter().all(|r| r.creux) { Champ::Vide } else { Champ::Entame });
        }
    }
    None
}

#[cfg(test)]
mod essais {
    use super::*;

    /// Un écran de SE (750 × 1334) : fond en dégradé, `n` ronds comme iOS les dessine, les premiers remplis.
    fn ecran(n: u32, remplis: u32, fond: u8, trait_: u8) -> image::RgbImage {
        let mut i = image::RgbImage::from_fn(750, 1334, |x, y| image::Rgb([fond.saturating_add((x / 40 + y / 60) as u8); 3]));
        for k in 0..n {
            let cx = 375.0 + (k as f64 - (n - 1) as f64 / 2.0) * 77.0;
            for (x, y, p) in i.enumerate_pixels_mut() {
                let d = ((x as f64 - cx).powi(2) + (y as f64 - 293.0).powi(2)).sqrt();
                if d <= 13.0 && (d >= 10.5 || k < remplis) {
                    *p = image::Rgb([trait_; 3]);
                }
            }
        }
        i
    }

    #[test]
    fn ronds_du_code() {
        assert_eq!(champ(&ecran(6, 0, 90, 250)), Some(Champ::Vide));
        assert_eq!(champ(&ecran(4, 0, 90, 250)), Some(Champ::Vide), "code à 4 chiffres");
        assert_eq!(champ(&ecran(6, 0, 220, 20)), Some(Champ::Vide), "ronds sombres sur fond clair");
        assert_eq!(champ(&ecran(6, 2, 90, 250)), Some(Champ::Entame));
        assert_eq!(champ(&ecran(6, 6, 90, 250)), Some(Champ::Entame));
        assert_eq!(champ(&ecran(5, 0, 90, 250)), None, "les points d'une page ne sont pas un code");
        assert_eq!(champ(&ecran(0, 0, 90, 250)), None);
        assert_eq!(champ(&image::RgbImage::new(750, 1334)), None, "écran éteint");
    }

    /// Sur de vraies captures, gardées hors du dépôt : SCX_CAPTURES=dossier cargo test -p scx-session captures -- --ignored --nocapture
    #[test]
    #[ignore]
    fn captures() {
        let Ok(d) = std::env::var("SCX_CAPTURES") else { return };
        for f in std::fs::read_dir(d).unwrap().flatten() {
            let Ok(img) = image::open(f.path()) else { continue };
            let img = img.to_rgb8();
            let t = std::time::Instant::now();
            println!("{:?} {:?} ({}x{}, {} ms)", f.file_name(), champ(&img), img.width(), img.height(), t.elapsed().as_millis());
        }
    }
}

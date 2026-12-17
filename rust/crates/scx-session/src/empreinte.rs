//! L'invite « Enable UI Automation — Utilisez Touch ID pour utiliser XCTest » : iOS la montre au lancement de WDA
//! sur un iPhone à bouton home qui a une empreinte enregistrée. Elle n'a qu'un bouton, « Annuler » : le code tapé au
//! clavier HID n'y fait rien, même avec Réglages › Développement › « Activer l'automatisation de l'IU » allumé
//! (mesuré sur le SE EA201E, iOS 27.2.1, 2026-12-17), et chaque relance de WDA en empile une de plus. L'empreinte
//! retirée de l'iPhone, l'invite demande le code, que la session tape (même SE, même jour). On la reconnaît donc, on
//! laisse le temps de poser le doigt ; sinon on les ferme toutes et on se passe de WDA (la ferme prend la vidéo CoreDevice).

use std::time::Duration;

/// Temps laissé pour poser le doigt.
pub const ATTENTE_DOIGT: Duration = Duration::from_secs(10);

/// Écrit au journal (la ferme y lit « pose ton doigt ») et affiché sur la page ouverte.
pub const POSE_TON_DOIGT: &str = "WDA : pose ton doigt sur le bouton de l'iPhone (ou retire son empreinte : le code suffira)";

/// La ferme cherche « Touch ID demandé » dans la fin du journal de la session.
pub const MESSAGE_TOUCH_ID: &str = "Touch ID demandé par iOS pour lancer WDA : retire l'empreinte de l'iPhone (Réglages › Touch ID et code), le code sera alors tapé tout seul";

/// L'empreinte rouge dans son rond blanc, en haut à gauche de la fiche : rend le centre du bouton « Annuler »
/// (fractions de l'écran), ou None si l'invite n'est pas affichée.
pub fn annuler(png: &[u8]) -> Option<(f64, f64)> {
    let im = image::load_from_memory(png).ok()?.to_rgb8();
    let (l, h) = (im.width() as f64, im.height() as f64);
    let (mut x0, mut x1, mut y0, mut y1, mut n) = (u32::MAX, 0, u32::MAX, 0, 0u32);
    for y in (h * 0.28) as u32..(h * 0.58) as u32 {
        for x in (l * 0.08) as u32..(l * 0.30) as u32 {
            let p = im.get_pixel(x, y).0;
            if p[0] > 190 && p[1] < 120 && p[2] < 140 {
                (x0, x1, y0, y1, n) = (x0.min(x), x1.max(x), y0.min(y), y1.max(y), n + 1);
            }
        }
    }
    if n == 0 {
        return None;
    }
    let (cote, haut) = ((x1 - x0 + 1) as f64, (y1 - y0 + 1) as f64);
    let blancs = (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (x, y))).filter(|&(x, y)| im.get_pixel(x, y).0.iter().all(|&c| c > 215)).count();
    let (rouge, blanc) = (n as f64 / (cote * haut), blancs as f64 / (cote * haut));
    // mesuré : 0,09 de la largeur, carré, 32 % de rouge et 34 % de blanc (des sillons, pas un rond plein)
    let reconnue = (0.06..0.14).contains(&(cote / l)) && (0.75..1.33).contains(&(haut / cote)) && (0.18..0.5).contains(&rouge) && (0.18..0.6).contains(&blanc);
    // « Annuler » est 137 pt sous l'empreinte, sur un écran de 375 pt de large
    reconnue.then(|| (0.5, ((y0 + y1) as f64 / 2.0 + l * 0.365) / h))
}

#[cfg(test)]
mod essais {
    use super::*;

    /// Écran de SE ; l'empreinte : `cote` px, en sillons rouge, blanc et rose (ou tout rouge : `plein`).
    fn ecran(x: u32, y: u32, cote: u32, plein: bool) -> Vec<u8> {
        let mut im = image::RgbImage::from_pixel(750, 1334, image::Rgb([150, 180, 190]));
        for j in 0..cote {
            for i in 0..cote {
                let c = if plein || i % 3 == 0 { [234, 68, 89] } else if i % 3 == 1 { [250, 250, 250] } else { [240, 170, 180] };
                im.put_pixel(x + i, y + j, image::Rgb(c));
            }
        }
        let mut png = std::io::Cursor::new(vec![]);
        im.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    #[test]
    fn invite_touch_id_reconnue() {
        let (x, y) = annuler(&ecran(130, 526, 67, false)).expect("empreinte de la photo du 2026-12-17");
        assert!(x == 0.5 && (y - 0.624).abs() < 0.01, "{y}");
        assert!(annuler(&ecran(130, 526, 67, true)).is_none(), "icône rouge pleine : pas une empreinte");
        assert!(annuler(&ecran(130, 526, 20, false)).is_none(), "pastille");
        assert!(annuler(&ecran(400, 526, 67, false)).is_none(), "ailleurs sur l'écran");
        assert!(annuler(b"pas une image").is_none());
        assert!(MESSAGE_TOUCH_ID.contains("Touch ID demandé") && POSE_TON_DOIGT.contains("pose ton doigt"), "cherchés tels quels par la ferme");
    }
}

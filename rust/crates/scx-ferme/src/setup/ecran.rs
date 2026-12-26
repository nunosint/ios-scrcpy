//! Ce que montre un iPhone : les textes lus sur une capture, et quelques couleurs (interrupteurs, curseur).
//! La lecture se fait sur la machine de la ferme, rien n'est envoyé : Windows.Media.Ocr sous Windows, Vision sous macOS.

use anyhow::{Context, Result};

/// Un texte lu à l'écran ; positions en fractions de l'écran (0 à 1), centre du texte, origine en haut à gauche.
#[derive(Debug, Clone, PartialEq)]
pub struct Texte {
    pub texte: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Ecran {
    pub textes: Vec<Texte>,
    pub png: Vec<u8>,
    pub pixels: Option<Pixels>,
}

#[derive(Debug, Clone)]
pub struct Pixels {
    pub largeur: usize,
    pub hauteur: usize,
    /// RVBA
    pub octets: Vec<u8>,
}

/// La lecture d'écran existe-t-elle sur cette machine ?
pub const LECTURE: bool = cfg!(any(windows, target_os = "macos"));

/// Minuscules, sans accents, apostrophes et espaces unifiés, et les signes que la lecture confond (l, I, 1, | ; O, 0)
/// ramenés au même.
pub fn normaliser(s: &str) -> String {
    let mut r = String::with_capacity(s.len());
    let mut espace = false;
    for c in s.chars().flat_map(char::to_lowercase) {
        if c.is_whitespace() {
            espace = true;
            continue;
        }
        if espace && !r.is_empty() {
            r.push(' ');
        }
        espace = false;
        match c {
            'à' | 'â' | 'ä' | 'á' | 'ã' | 'å' => r.push('a'),
            'é' | 'è' | 'ê' | 'ë' => r.push('e'),
            'î' | 'ï' | 'í' | 'ì' | 'i' | '1' | '|' | 'ı' => r.push('l'),
            'ô' | 'ö' | 'ó' | 'ò' | 'õ' | '0' => r.push('o'),
            'û' | 'ü' | 'ù' | 'ú' => r.push('u'),
            'ç' => r.push('c'),
            'ñ' => r.push('n'),
            'œ' => r.push_str("oe"),
            '’' | '‘' | '`' | '´' => r.push('\''),
            // accents écrits à part (iOS et macOS les séparent parfois)
            '\u{300}'..='\u{36f}' => {}
            c => r.push(c),
        }
    }
    r.trim_matches([' ', '›', '>', '•', '·']).to_owned()
}

fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut ligne: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonale = ligne[0];
        ligne[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let garde = ligne[j + 1];
            ligne[j + 1] = (garde + 1).min(ligne[j] + 1).min(diagonale + usize::from(ca != *cb));
            diagonale = garde;
        }
    }
    ligne[b.len()]
}

/// « Libellé » : le texte entier (une faute de lecture tolérée sur 10 lettres). « ~morceau » : contenu dans le texte.
pub fn correspond(texte: &str, motif: &str) -> bool {
    let t = normaliser(texte);
    if let Some(m) = motif.strip_prefix('~') {
        return t.contains(&normaliser(m));
    }
    let m = normaliser(motif);
    let n = m.chars().count();
    t == m || (n >= 10 && distance(&t, &m) <= n / 10)
}

impl Pixels {
    pub fn couleur(&self, x: f64, y: f64) -> Option<(i32, i32, i32)> {
        if !(0.0..1.0).contains(&x) || !(0.0..1.0).contains(&y) {
            return None;
        }
        let k = ((y * self.hauteur as f64) as usize * self.largeur + (x * self.largeur as f64) as usize) * 4;
        let o = self.octets.get(k..k + 3)?;
        Some((o[0].into(), o[1].into(), o[2].into()))
    }

    /// Le bouton d'AssistiveTouch où qu'il soit : un disque clair dans deux anneaux de plus en plus sombres, de rayons
    /// fixes en points (écrans de 375, 390 à 393 ou 428 à 440 points de large). Rend son centre.
    pub fn bouton_flottant(&self) -> Option<(f64, f64)> {
        [375.0, 392.0, 432.0]
            .into_iter()
            .filter_map(|p| self.bouton_de(p))
            .max_by_key(|b| b.2)
            .map(|(x, y, _)| (x, y))
    }

    fn bouton_de(&self, points: f64) -> Option<(f64, f64, usize)> {
        let (l, h) = (self.largeur as f64, self.hauteur as f64);
        let bords = [14.7, 18.35, 21.7].map(|b| b / points * l);
        let e = 1.33 / points * l;
        let gris = |x: f64, y: f64| -> i32 {
            if x < 0.0 || y < 0.0 || x >= l || y >= h {
                return -1;
            }
            let k = (y as usize * self.largeur + x as usize) * 4;
            self.octets[k..k + 3].iter().map(|o| i32::from(*o)).sum()
        };
        let angles: Vec<(f64, f64)> = (0..24).map(|n| (f64::from(n) * std::f64::consts::PI / 12.0).sin_cos()).map(|(s, c)| (c, s)).collect();
        let pas = (l / points).max(1.0);
        let mut mieux: Option<(f64, f64, usize)> = None;
        let mut cy = bords[2];
        while cy <= h - bords[2] {
            let mut cx = bords[2];
            while cx <= l - bords[2] {
                let mut bons = 0;
                for (n, (c, s)) in angles.iter().enumerate() {
                    if bons + 24 - n < 15 {
                        break; // ne peut plus y arriver
                    }
                    let vus = bords.iter().all(|r| {
                        let d = gris(cx + (r - e) * c, cy + (r - e) * s);
                        let f = gris(cx + (r + e) * c, cy + (r + e) * s);
                        f >= 0 && (9..500).contains(&(d - f))
                    });
                    bons += usize::from(vus);
                }
                if bons >= 15 && mieux.is_none_or(|m| bons > m.2) {
                    mieux = Some((cx / l, cy / h, bons));
                }
                cx += pas;
            }
            cy += pas;
        }
        mieux
    }
}

impl Ecran {
    /// « a|b » : l'un ou l'autre.
    pub fn montre(&self, motif: &str) -> bool {
        motif.split('|').any(|m| self.textes.iter().any(|t| correspond(&t.texte, m)))
    }

    /// Le pavé du code de l'écran verrouillé (ses touches n'apparaissent pas sur les captures).
    pub fn pave(&self) -> bool {
        self.montre("Urgence|Emergency") && self.montre("~Saisissez le code|~saisie du code|~Enter Passcode")
    }

    /// Écran verrouillé (l'invite du bas) ou éteint (rien à lire, pas même l'heure).
    pub fn verrouille(&self) -> bool {
        self.textes.is_empty()
            || self.pave()
            || (self.montre("Urgence|Emergency") && self.montre("Utiliser le code|Use Passcode"))
            || self.horloge()
            || self.montre("~sur le bouton principal pour|~vers le haut pour ouvrir|~vers le haut pour déverrouiller|~press home to|~swipe up to")
    }

    /// La grande horloge de l'écran verrouillé, centrée sous la barre d'état : iOS n'écrit pas toujours l'invite du bas
    /// (Exemple, 2026-12-26 : l'écran passait pour ouvert).
    fn horloge(&self) -> bool {
        self.textes.iter().any(|t| {
            let mut p = t.texte.trim().split(':');
            let nombre = |s: Option<&str>, tailles: &[usize]| s.is_some_and(|s| tailles.contains(&s.len()) && s.bytes().all(|c| c.is_ascii_digit()));
            (0.4..0.6).contains(&t.x) && (0.12..0.3).contains(&t.y) && nombre(p.next(), &[1, 2]) && nombre(p.next(), &[2]) && p.next().is_none()
        })
    }

    /// Les textes qui portent l'un des libellés, de haut en bas.
    pub fn trouver(&self, libelles: &[String], haut: f64, bas: f64) -> Vec<Texte> {
        let mut l: Vec<Texte> =
            self.textes.iter().filter(|t| t.y >= haut && t.y <= bas && libelles.iter().any(|m| correspond(&t.texte, m))).cloned().collect();
        l.sort_by(|a, b| a.y.total_cmp(&b.y));
        l
    }

    /// Le curseur de « Taille du texte » : un bouton blanc sur une barre grise, en bas de l'écran.
    pub fn curseur(&self) -> Option<(f64, f64)> {
        let p = self.pixels.as_ref()?;
        let xs: Vec<f64> = (0..=162).map(|i| 0.172 + 0.004 * f64::from(i)).collect();
        for j in 0..=90 {
            let y = 0.97 - 0.003 * f64::from(j);
            let blancs: Vec<f64> =
                xs.iter().copied().filter(|x| !p.couleur(*x, y).is_some_and(|c| c.0 < 175 && (c.0 - c.2).abs() < 12)).collect();
            if (xs.len() - blancs.len()) * 10 <= xs.len() * 7 || blancs.len() < 12 {
                continue;
            }
            let (a, b) = (blancs[0], blancs[blancs.len() - 1]);
            if b - a < 0.16 {
                return Some(((a + b) / 2.0, y));
            }
        }
        None
    }

    /// Le bouton flottant d'AssistiveTouch est-il posé sur le bord droit de la ligne `y` ? Il prendrait l'appui.
    /// Les deux marges d'une page de Réglages ont la même couleur, sauf sous ce bouton.
    pub fn couvert(&self, y: f64) -> bool {
        let Some(p) = &self.pixels else { return false };
        [-0.02, 0.0, 0.02].into_iter().any(|d| match (p.couleur(0.02, y + d), p.couleur(0.97, y + d)) {
            (Some(a), Some(b)) => (a.0 - b.0).abs().max((a.1 - b.1).abs()).max((a.2 - b.2).abs()) > 40,
            _ => false,
        })
    }

    /// L'interrupteur à droite de la ligne `y` est-il vert (allumé) ? None sans image.
    pub fn interrupteur_allume(&self, y: f64) -> Option<bool> {
        let p = self.pixels.as_ref()?;
        let (mut verts, mut total) = (0, 0);
        for i in 0..40 {
            for j in 0..9 {
                let Some((r, v, b)) = p.couleur(0.78 + 0.17 * f64::from(i) / 39.0, y - 0.012 + 0.003 * f64::from(j)) else { continue };
                total += 1;
                verts += u32::from(v > 150 && v - r > 60 && v - b > 50);
            }
        }
        (total > 0).then(|| f64::from(verts) / f64::from(total) > 0.08)
    }

    pub fn resume(&self) -> String {
        self.textes.iter().take(6).map(|t| t.texte.as_str()).collect::<Vec<_>>().join(" / ")
    }
}

/// Lit une capture PNG (0,1 à 0,5 s : à appeler hors des tâches asynchrones).
pub fn lire_capture(png: Vec<u8>) -> Result<Ecran> {
    let image = image::load_from_memory_with_format(&png, image::ImageFormat::Png).context("capture d'écran illisible")?.into_rgba8();
    let pixels = Pixels { largeur: image.width() as usize, hauteur: image.height() as usize, octets: image.into_raw() };
    let textes = lire_textes(&png, &pixels)?;
    Ok(Ecran { textes, png, pixels: Some(pixels) })
}

#[cfg(target_os = "macos")]
fn lire_textes(png: &[u8], _: &Pixels) -> Result<Vec<Texte>> {
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
    use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};
    objc2::rc::autoreleasepool(|_| {
        let demande = VNRecognizeTextRequest::new();
        demande.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        demande.setRecognitionLanguages(&NSArray::from_retained_slice(&[NSString::from_str("fr-FR"), NSString::from_str("en-US")]));
        demande.setUsesLanguageCorrection(false); // un nom de réseau ne doit pas être « corrigé »
        let lecteur = VNImageRequestHandler::initWithData_options(VNImageRequestHandler::alloc(), &NSData::with_bytes(png), &NSDictionary::new());
        let demandes: &VNRequest = &demande;
        lecteur.performRequests_error(&NSArray::from_slice(&[demandes])).map_err(|e| anyhow::anyhow!("lecture de l'écran : {e}"))?;
        let mut textes = Vec::new();
        for o in demande.results().iter().flat_map(|r| r.iter()) {
            let Some(t) = o.topCandidates(1).iter().next() else { continue };
            // SAFETY: simple lecture d'un rectangle, sans condition particulière
            let b = unsafe { o.boundingBox() };
            textes.push(Texte { texte: t.string().to_string(), x: b.origin.x + b.size.width / 2.0, y: 1.0 - b.origin.y - b.size.height / 2.0 });
        }
        Ok(textes)
    })
}

#[cfg(windows)]
fn lire_textes(_: &[u8], p: &Pixels) -> Result<Vec<Texte>> {
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
    use windows::Media::Ocr::OcrEngine;
    use windows::Storage::Streams::DataWriter;
    use windows::core::HSTRING;
    let lecteur = Language::CreateLanguage(&HSTRING::from("fr-FR"))
        .and_then(|l| OcrEngine::TryCreateFromLanguage(&l))
        .or_else(|_| OcrEngine::TryCreateFromUserProfileLanguages())
        .context("Windows n'a pas la lecture de texte en français (Paramètres › Heure et langue)")?;
    // agrandie deux fois : les petits textes se lisent mieux
    let k = if p.largeur.max(p.hauteur) * 2 <= OcrEngine::MaxImageDimension()? as usize { 2 } else { 1 };
    let (l, h) = (p.largeur * k, p.hauteur * k);
    let mut octets = Vec::with_capacity(l * h * 4);
    for y in 0..h {
        for x in 0..l {
            let i = (y / k * p.largeur + x / k) * 4;
            octets.extend_from_slice(&[p.octets[i + 2], p.octets[i + 1], p.octets[i], 255]);
        }
    }
    let ecrit = DataWriter::new()?;
    ecrit.WriteBytes(&octets)?;
    let image = SoftwareBitmap::CreateCopyFromBuffer(&ecrit.DetachBuffer()?, BitmapPixelFormat::Bgra8, l as i32, h as i32)?;
    let resultat = lecteur.RecognizeAsync(&image)?.join()?;
    let mut textes = Vec::new();
    for ligne in resultat.Lines()? {
        let mut mots = Vec::new();
        for m in ligne.Words()? {
            let r = m.BoundingRect()?;
            mots.push(Mot { texte: m.Text()?.to_string(), x: r.X.into(), y: r.Y.into(), largeur: r.Width.into(), hauteur: r.Height.into() });
        }
        textes.extend(couper(&mots, l as f64, h as f64));
    }
    Ok(textes)
}

#[cfg(not(any(windows, target_os = "macos")))]
fn lire_textes(_: &[u8], _: &Pixels) -> Result<Vec<Texte>> {
    anyhow::bail!("la lecture d'écran n'existe que sous Windows et macOS")
}

#[cfg(any(windows, test))]
struct Mot {
    texte: String,
    x: f64,
    y: f64,
    largeur: f64,
    hauteur: f64,
}

/// Windows met sur une même ligne un libellé et sa valeur (« Wi-Fi      Maison ») : un grand vide les sépare.
#[cfg(any(windows, test))]
fn couper(mots: &[Mot], largeur: f64, hauteur: f64) -> Vec<Texte> {
    let mut sortie = Vec::new();
    let mut debut = 0;
    for i in 1..=mots.len() {
        let vide = mots.get(i).map(|m| m.x - mots[i - 1].x - mots[i - 1].largeur);
        let haut = mots[debut..i].iter().map(|m| m.hauteur).fold(0.0, f64::max);
        if vide.is_some_and(|v| v < 1.3 * haut) {
            continue;
        }
        let g = &mots[debut..i];
        let y0 = g.iter().map(|m| m.y).fold(f64::MAX, f64::min);
        let y1 = g.iter().map(|m| m.y + m.hauteur).fold(0.0, f64::max);
        let fin = &g[g.len() - 1];
        sortie.push(Texte {
            texte: g.iter().map(|m| m.texte.as_str()).collect::<Vec<_>>().join(" "),
            x: (g[0].x + fin.x + fin.largeur) / 2.0 / largeur,
            y: (y0 + y1) / 2.0 / hauteur,
        });
        debut = i;
    }
    sortie
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn libelles() {
        assert!(correspond("Déverrouiller l’iPhone", "deverrouiller l'iphone"));
        assert!(correspond("MÀJ  automatiques ›", "MÀJ automatiques"));
        assert!(correspond("Verrouillage autornatique", "Verrouillage automatique"), "deux fautes sur 24 lettres");
        assert!(!correspond("Activer", "Activé|"), "court : exact");
        assert!(correspond("Vous avez la dernière version", "~derniere version"));
        assert!(correspond("AppIe", "Apple") && correspond("l0", "lO"), "lettres que la lecture confond");
        assert!(!correspond("Orientation portrait déverrouillée", "~portrait verrouillée"));
    }

    #[test]
    fn ecran_verrouille() {
        let e = |l: &[&str]| Ecran { textes: l.iter().map(|t| Texte { texte: (*t).into(), x: 0.5, y: 0.5 }).collect(), ..Default::default() };
        assert!(e(&[]).verrouille(), "éteint");
        assert!(e(&["12:04", "Appuyez sur le bouton principal pour ouvrir"]).verrouille());
        assert!(e(&["Saisissez le code", "Urgence", "Annuler"]).verrouille());
        assert!(e(&["Saisissez le code", "Urgence", "Annuler"]).pave());
        assert!(!e(&["12:04", "Réglages"]).verrouille());
        assert!(!e(&["Tapez votre code", "Annuler"]).verrouille(), "le code demandé dans Réglages");
        let horloge = |y| Ecran { textes: vec![Texte { texte: "13:59".into(), x: 0.5, y }], ..Default::default() };
        assert!(horloge(0.19).verrouille(), "sans l'invite du bas (SE, 2026-12-26)");
        assert!(!horloge(0.02).verrouille(), "la barre d'état");
    }

    #[test]
    fn interrupteur_curseur_et_bouton_flottant() {
        let mut o = vec![240u8; 200 * 400 * 4];
        let mut peindre = |x: std::ops::Range<usize>, y: std::ops::Range<usize>, c: [u8; 3]| {
            for j in y {
                for i in x.clone() {
                    o[(j * 200 + i) * 4..][..3].copy_from_slice(&c);
                }
            }
        };
        peindre(165..188, 195..206, [52, 199, 89]); // interrupteur vert à mi-hauteur
        peindre(170..200, 290..310, [130; 3]); // bouton flottant à 0,75
        peindre(34..166, 350..353, [150; 3]); // barre du curseur
        peindre(60..80, 350..353, [255; 3]);
        let e = Ecran { pixels: Some(Pixels { largeur: 200, hauteur: 400, octets: o }), ..Default::default() };
        assert_eq!(e.interrupteur_allume(0.5), Some(true));
        assert_eq!(e.interrupteur_allume(0.3), Some(false));
        assert!(e.couvert(0.75) && !e.couvert(0.5));
        let (x, y) = e.curseur().unwrap();
        assert!((x - 0.35).abs() < 0.02 && (y - 0.878).abs() < 0.01, "{x} {y}");
    }

    #[test]
    fn bouton_trouve_par_ses_anneaux() {
        // un écran de 375 points : fond uni, un rond plein (une icône) et le bouton à gauche
        let ecran = |bouton: bool| {
            let mut o = vec![160u8; 375 * 812 * 4];
            for y in 0..812usize {
                for x in 0..375usize {
                    let r = (x as f64 - 40.0).hypot(y as f64 - 480.0);
                    let g = match r {
                        _ if (x as f64 - 300.0).hypot(y as f64 - 200.0) < 22.0 => 250,
                        _ if !bouton || r > 30.0 => 160,
                        r if r > 21.7 => 60,
                        r if r > 18.35 => 90,
                        r if r > 14.7 => 120,
                        _ => 200,
                    };
                    o[(y * 375 + x) * 4..][..3].copy_from_slice(&[g; 3]);
                }
            }
            Pixels { largeur: 375, hauteur: 812, octets: o }
        };
        let (x, y) = ecran(true).bouton_flottant().unwrap();
        assert!((x - 40.0 / 375.0).abs() < 0.01 && (y - 480.0 / 812.0).abs() < 0.01);
        assert_eq!(ecran(false).bouton_flottant(), None);
    }

    #[test]
    fn ligne_coupee_aux_grands_vides() {
        let mot = |t: &str, x: f64, l: f64| Mot { texte: t.into(), x, y: 100.0, largeur: l, hauteur: 20.0 };
        let r = couper(&[mot("Nom", 40.0, 60.0), mot("du", 106.0, 30.0), mot("réseau", 142.0, 80.0), mot("Maison", 600.0, 90.0)], 750.0, 1000.0);
        assert_eq!(r.iter().map(|t| t.texte.as_str()).collect::<Vec<_>>(), ["Nom du réseau", "Maison"]);
        assert!((r[1].x - 0.86).abs() < 0.01 && (r[0].y - 0.11).abs() < 0.001);
        assert!(couper(&[], 1.0, 1.0).is_empty());
    }
}

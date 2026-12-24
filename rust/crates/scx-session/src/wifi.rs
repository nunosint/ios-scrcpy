//! Wi-Fi de base de la ferme (« wifi » de ferme.json : nom et mot de passe) : un profil de configuration posé par
//! USB, puis validé dans Réglages par WDA (bouton « Installer », code de l'iPhone au doigt HID). L'iPhone rejoint
//! ensuite ce réseau tout seul, à chaque fois. Ni Raccourcis (aucune action ne rejoint un réseau) ni supervision.

use crate::preparer::elements;
use serde_json::Value;

/// Le Wi-Fi réglé pour la ferme : (nom, mot de passe), None s'il n'y en a pas.
/// Le Wi-Fi de la ferme pour un iPhone : réseau, mot de passe et proxy effectif (le sien, sinon celui du serveur ;
/// « aucun » pour s'en passer). Rangé dans la config de la ferme : {"wifi": {nom, mdp, proxy, proxys: {udid: …}}}.
#[derive(Clone, Debug)]
pub struct Reglage {
    pub nom: String,
    pub mdp: String,
    pub proxy: Option<scx_device::ProxyWifi>,
}

impl Reglage {
    /// Ce que la mémoire note une fois le profil posé : le nom seul sans proxy (comme avant), sinon le nom et une
    /// empreinte du proxy. Le proxy change : l'empreinte aussi, et le profil est reposé.
    pub fn empreinte(&self) -> String {
        use std::hash::{Hash, Hasher};
        match &self.proxy {
            None => self.nom.clone(),
            Some(x) => {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                x.hash(&mut h);
                format!("{}#{:016x}", self.nom, h.finish())
            }
        }
    }
    /// Le proxy en clair, sans mot de passe (pour l'app)
    pub fn proxy_lisible(&self) -> Option<String> {
        self.proxy.as_ref().map(|x| if !x.pac.is_empty() { x.pac.clone() } else { format!("{}:{}", x.hote, x.port) })
    }
}

pub fn proxy_de(v: &Value) -> Option<scx_device::ProxyWifi> {
    if v.get("aucun").and_then(|a| a.as_bool()) == Some(true) {
        return None;
    }
    let t = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").trim().to_owned();
    let x = scx_device::ProxyWifi {
        hote: t("hote"),
        port: v.get("port").and_then(|p| p.as_u64()).unwrap_or(0) as u16,
        utilisateur: t("utilisateur"),
        mdp: v.get("mdp").and_then(|m| m.as_str()).unwrap_or("").to_owned(),
        pac: t("pac"),
    };
    (!x.pac.is_empty() || (!x.hote.is_empty() && x.port > 0)).then_some(x)
}

pub fn reglage_de(c: &Value, udid: &str) -> Option<Reglage> {
    let w = c.get("wifi")?;
    let nom = w.get("nom")?.as_str()?.trim().to_owned();
    if nom.is_empty() {
        return None;
    }
    let propre = w.get("proxys").and_then(|p| p.get(udid));
    let proxy = match propre {
        Some(p) => proxy_de(p),
        None => w.get("proxy").and_then(proxy_de),
    };
    Some(Reglage { nom, mdp: w.get("mdp").and_then(|m| m.as_str()).unwrap_or("").to_owned(), proxy })
}

pub fn reglage_ferme(udid: &str) -> Option<Reglage> {
    reglage_de(&crate::installation::config_ferme()?, udid)
}

/// Un élément visible portant l'un de ces libellés (rect non vide) ; s'il y en a plusieurs, le dernier de l'arbre :
/// une feuille ou une alerte arrive après la page qu'elle recouvre (« Installer » de la barre puis celui de l'alerte).
pub fn trouver(arbre: &Value, libelles: &[&str], types: &[&str]) -> Option<(f64, f64)> {
    elements(arbre)
        .into_iter()
        .filter(|e| types.is_empty() || e["type"].as_str().is_some_and(|t| types.contains(&t)))
        .filter(|e| e["label"].as_str().or(e["name"].as_str()).is_some_and(|l| libelles.contains(&l)))
        .filter(|e| e["isVisible"].as_str() != Some("0") && e["isVisible"].as_bool() != Some(false))
        .filter_map(|e| {
            let r = &e["rect"];
            let (w, h) = (r["width"].as_f64()?, r["height"].as_f64()?);
            (w > 0.0 && h > 0.0).then(|| (r["x"].as_f64().unwrap_or(0.0) + w / 2.0, r["y"].as_f64().unwrap_or(0.0) + h / 2.0))
        })
        .last()
}

pub const BOUTONS: &[&str] = &["Button"];
pub const PROFIL_TELECHARGE: &[&str] = &["Profil téléchargé", "Profile Downloaded"];
pub const INSTALLER: &[&str] = &["Installer", "Install"];
pub const FINI: &[&str] = &["Terminé", "OK", "Done"];
pub const INSTALLE: &[&str] = &["Profil installé", "Profile Installed"];
pub const CODE: &[&str] = &["Tapez votre code", "Saisir le code", "Saisissez le code", "Saisissez votre code", "Enter Passcode", "Enter your passcode", "Enter Your Passcode"];
/// Wallet ouvert par un appui de trop (« Appuyez deux fois pour payer ») : à refermer
pub const WALLET: &[&str] = &["Appuyez deux fois pour payer", "Double-Click to Pay", "Double-click to Pay", "Double-Click to Pay with Face ID"];

/// Un seul iPhone à la fois par ferme pose son Wi-Fi (sinon tous s'allument et se déverrouillent ensemble) :
/// fichier « wifi.tour » à côté de la config de la ferme, créé en exclusif, retiré à la fin (ou périmé après 4 min).
pub struct Tour(Option<std::path::PathBuf>);
impl Drop for Tour {
    fn drop(&mut self) {
        if let Some(f) = &self.0 {
            let _ = std::fs::remove_file(f);
        }
    }
}
pub async fn attendre_son_tour() -> Tour {
    let Some(dossier) = std::env::var_os("SCX_FERME_CONFIG").and_then(|f| std::path::Path::new(&f).parent().map(|d| d.to_path_buf())) else {
        return Tour(None); // session seule, sans ferme
    };
    let f = dossier.join("wifi.tour");
    for _ in 0..180 {
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&f) {
            Ok(_) => return Tour(Some(f)),
            Err(_) => {
                let perime = std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 240);
                if perime {
                    let _ = std::fs::remove_file(&f);
                    continue;
                }
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    }
    Tour(None) // 15 min d'attente : on passe quand même
}

/// iOS 27 : juste après le dépôt, une alerte « Profil téléchargé » (« Vérifiez le profil dans l'app Réglages… ») à fermer
pub const FERMER: &[&str] = &["Fermer", "Close", "Ignorer", "Dismiss"];

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn le_bouton_de_l_alerte_passe_avant_celui_de_la_barre() {
        let a = json!({"type": "Application", "rect": {"x": 0, "y": 0, "width": 390, "height": 844}, "children": [
            {"type": "NavigationBar", "rect": {"x": 0, "y": 40, "width": 390, "height": 44}, "children": [
                {"type": "Button", "label": "Installer", "rect": {"x": 300, "y": 50, "width": 80, "height": 30}}]},
            {"type": "StaticText", "label": "Installer", "rect": {"x": 0, "y": 300, "width": 390, "height": 20}},
            {"type": "Alert", "rect": {"x": 0, "y": 600, "width": 390, "height": 200}, "children": [
                {"type": "Button", "label": "Installer", "rect": {"x": 20, "y": 700, "width": 350, "height": 50}},
                {"type": "Button", "label": "Install", "rect": {"x": 20, "y": 760, "width": 350, "height": 0}}]},
        ]});
        assert_eq!(trouver(&a, INSTALLER, BOUTONS), Some((195.0, 725.0)));
        assert_eq!(trouver(&a, FINI, BOUTONS), None);
        assert!(trouver(&a, INSTALLER, &[]).is_some());
    }

    #[test]
    fn oui_a_droite_du_bouton_bleu() {
        let mut img = image::RgbImage::from_pixel(375, 812, image::Rgb([200, 190, 220]));
        for y in 467..515 {
            for x in 43..181 {
                img.put_pixel(x, y, image::Rgb([0, 122, 230]));
            }
        }
        let (x, y) = bouton_oui(&img).unwrap();
        assert!((x - 0.70).abs() < 0.02 && (y - 0.604).abs() < 0.01, "{x} {y}");
        assert!(fermer_alerte(&img).is_none(), "« Non » n'est jamais touché");
        assert!(demande_confiance("Faire confiance à cet ordinateur ?\nVos réglages") && !demande_confiance("Profil téléchargé"));
    }

    #[test]
    fn proxy_du_serveur_ou_de_l_iphone() {
        let c = json!({"wifi": {"nom": "Box", "mdp": "motdepasse1",
            "proxy": {"hote": "10.0.0.1", "port": 3128},
            "proxys": {"A": {"hote": "10.0.0.9", "port": 8080, "utilisateur": "u", "mdp": "p"}, "B": {"aucun": true}}}});
        let r = reglage_de(&c, "Z").unwrap();
        assert_eq!(r.proxy_lisible().as_deref(), Some("10.0.0.1:3128"));
        assert_eq!(reglage_de(&c, "A").unwrap().proxy_lisible().as_deref(), Some("10.0.0.9:8080"));
        assert!(reglage_de(&c, "B").unwrap().proxy.is_none(), "« aucun » : pas celui du serveur");
        assert_eq!(reglage_de(&c, "B").unwrap().empreinte(), "Box", "sans proxy, la mémoire garde le nom seul (comme avant)");
        assert_ne!(r.empreinte(), reglage_de(&c, "A").unwrap().empreinte());
        assert!(reglage_de(&json!({"wifi": {"nom": "Box", "proxy": {"hote": "x"}}}), "Z").unwrap().proxy.is_none(), "sans port : pas de proxy");
    }
}

// ── Validation du profil sans WDA : l'écran est lu sur la capture CoreDevice, par couleurs ──────────────────
// (positions en fractions de l'écran, comme les touchers du doigt HID ; mêmes repères sur tous les modèles)

pub(crate) fn bleu(p: &image::Rgb<u8>) -> bool {
    let [r, g, b] = p.0;
    b > 190 && r < 110 && (70..200).contains(&g) && b as i32 - r as i32 > 110
}

fn rouge(p: &image::Rgb<u8>) -> bool {
    let [r, g, b] = p.0;
    r > 170 && g < 110 && b < 110 && r as i32 - g as i32 > 90
}

/// Pixels qui passent le filtre dans la zone (fractions) : (centre, boîte x0 y0 x1 y1, nombre)
pub(crate) fn zone(img: &image::RgbImage, (x0, y0, x1, y1): (f64, f64, f64, f64), f: fn(&image::Rgb<u8>) -> bool) -> Option<((f64, f64), (f64, f64, f64, f64), usize)> {
    let (l, h) = (img.width() as f64, img.height() as f64);
    let (px0, py0, px1, py1) = ((x0 * l) as u32, (y0 * h) as u32, ((x1 * l) as u32).min(img.width()), ((y1 * h) as u32).min(img.height()));
    let (mut n, mut sx, mut sy) = (0usize, 0f64, 0f64);
    let (mut bx0, mut by0, mut bx1, mut by1) = (u32::MAX, u32::MAX, 0, 0);
    for y in py0..py1 {
        for x in px0..px1 {
            if f(img.get_pixel(x, y)) {
                n += 1;
                sx += x as f64;
                sy += y as f64;
                (bx0, by0, bx1, by1) = (bx0.min(x), by0.min(y), bx1.max(x), by1.max(y));
            }
        }
    }
    (n > 0).then(|| ((sx / n as f64 / l, sy / n as f64 / h), (bx0 as f64 / l, by0 as f64 / h, (bx1 + 1) as f64 / l, (by1 + 1) as f64 / h), n))
}

/// Bouton bleu plein (capsule, rond) dans la zone : pas un texte bleu (peu rempli) ni quelques pixels
fn bouton_bleu(img: &image::RgbImage, z: (f64, f64, f64, f64)) -> Option<((f64, f64), (f64, f64, f64, f64))> {
    let (c, b, n) = zone(img, z, bleu)?;
    let aire = (b.2 - b.0) * img.width() as f64 * (b.3 - b.1) * img.height() as f64;
    (b.3 - b.1 > 0.025 && n as f64 > 0.35 * aire).then_some((c, b))
}

/// « Installer » (capsule bleue en haut à droite des pages du profil), puis la coche de « Profil installé »
pub fn bouton_haut_droite(img: &image::RgbImage) -> Option<(f64, f64)> {
    // sous la barre d'état (violette pendant une diffusion, sur les iPhone à bouton : 3 % de la hauteur)
    bouton_bleu(img, (0.55, 0.035, 1.0, 0.2)).map(|(c, _)| c)
}

/// Une alerte ouverte (« Profil téléchargé » : Fermer ; « Terminer de configurer l'iPhone » : Plus tard | OK) :
/// où toucher pour la refermer. Un bouton bleu sur toute la largeur est le seul bouton ; bleu à droite, c'est
/// l'action proposée : on touche l'autre, à gauche (Plus tard, Annuler).
pub fn fermer_alerte(img: &image::RgbImage) -> Option<(f64, f64)> {
    let ((cx, cy), b) = bouton_bleu(img, (0.05, 0.38, 0.95, 0.8))?;
    if b.0 < 0.3 && b.2 > 0.7 {
        Some((cx, cy))
    } else if b.0 > 0.5 {
        Some((1.0 - cx, cy))
    } else {
        None
    }
}

/// « Faire confiance à cet ordinateur ? » : le texte de l'alerte, en français ou en anglais
pub fn demande_confiance(texte: &str) -> bool {
    let t = texte.to_lowercase();
    t.contains("confiance à cet ordinateur") || t.contains("trust this computer")
}

/// Sur cette alerte, « Non » est le bouton bleu de gauche : « Oui » est son symétrique, à droite. Cherché ligne par
/// ligne (bleu sur plus du quart de l'écran, à gauche seulement) : l'alerte peut être posée sur l'écran d'accueil,
/// dont les icônes sont bleues elles aussi.
pub fn bouton_oui(img: &image::RgbImage) -> Option<(f64, f64)> {
    let (l, h) = (img.width(), img.height());
    let compte = |y: u32, x0: u32, x1: u32| (x0..x1).filter(|&x| bleu(img.get_pixel(x, y))).count() as f64 / l as f64;
    let mut debut = None;
    for y in h * 38 / 100..h * 80 / 100 {
        if compte(y, l / 20, l / 2) > 0.2 && compte(y, l / 2, l * 19 / 20) < 0.03 {
            debut.get_or_insert(y);
        } else if let Some(d) = debut.take()
            && (y - d) as f64 / h as f64 > 0.025
        {
            let milieu = (d + y) / 2;
            let xs: Vec<u32> = (l / 20..l / 2).filter(|&x| bleu(img.get_pixel(x, d + (y - d) / 6))).collect();
            let cx = (*xs.first()? + *xs.last()?) as f64 / 2.0 / l as f64;
            return Some((1.0 - cx, milieu as f64 / h as f64));
        }
    }
    None
}

/// « Installer » en rouge dans l'alerte de confirmation (à droite d'« Annuler ») ; pas « Supprimer le profil
/// téléchargé », rouge lui aussi mais centré et large
pub fn installer_rouge(img: &image::RgbImage) -> Option<(f64, f64)> {
    let (c, b, n) = zone(img, (0.05, 0.35, 0.95, 0.85), rouge)?;
    (n > 40 && b.0 > 0.5 && b.2 - b.0 < 0.4).then_some(c)
}

/// « Remplacer » en rouge, centré, en haut de l'alerte « Vous possédez déjà un raccourci intitulé… »
pub fn remplacer_rouge(img: &image::RgbImage) -> Option<(f64, f64)> {
    let (c, b, n) = zone(img, (0.1, 0.35, 0.9, 0.7), rouge)?;
    (n > 40 && (c.0 - 0.5).abs() < 0.06 && b.2 - b.0 < 0.4 && b.3 - b.1 < 0.04).then_some(c)
}

/// Les cartes de la page « VPN et gestion de l'appareil », de haut en bas (haut, bas en fractions) : blocs qui
/// n'ont pas la couleur du fond sur la colonne à 75 % (les séparateurs d'une carte n'ont pas non plus sa couleur)
fn cartes(img: &image::RgbImage) -> Vec<(f64, f64)> {
    let (l, h) = (img.width(), img.height());
    let x = l * 3 / 4;
    let fond = img.get_pixel(x, h * 97 / 100).0;
    let ecart = |y: u32| {
        let p = img.get_pixel(x, y).0;
        (0..3).map(|i| (p[i] as i32 - fond[i] as i32).abs()).sum::<i32>() > 12
    };
    let mut l = Vec::new();
    let mut debut = None;
    for y in h / 8..h * 96 / 100 {
        match (ecart(y), debut) {
            (true, None) => debut = Some(y),
            (false, Some(d)) => {
                if (y - d) as f64 / h as f64 > 0.035 {
                    l.push((d as f64 / h as f64, y as f64 / h as f64));
                }
                debut = None;
            }
            _ => {}
        }
    }
    l
}

/// La ligne du profil téléchargé : section « Profil téléchargé », dernière carte, ou avant-dernière quand la
/// section « Profil de configuration » (profils déjà installés) la suit
pub fn carte_du_profil(img: &image::RgbImage, deja_installes: bool) -> Option<(f64, f64)> {
    let l = cartes(img);
    let i = l.len().checked_sub(if deja_installes { 2 } else { 1 })?;
    let (haut, bas) = l[i];
    (bas - haut < 0.2).then_some((0.5, (haut + bas) / 2.0))
}

/// Alerte d'iOS 27 à un seul bouton gris sur toute sa largeur (« Disposition des icônes » : OK) : où le toucher.
/// Mesuré sur le SE 4E5F60 : bouton (202,202,204) de 79 % de la largeur sur 7 % de la hauteur, panneau (234,234,235).
/// Lignes où le gris neutre couvre au moins 55 % de la largeur, sur 4 à 10 % de la hauteur, avec le panneau clair
/// juste au-dessus (les cartes de la page, grisées par l'alerte, ont du gris foncé au-dessus).
pub fn alerte_bouton_gris(img: &image::RgbImage) -> Option<(f64, f64)> {
    let (l, h) = (img.width(), img.height());
    let gris = |p: &image::Rgb<u8>| {
        let [r, g, b] = p.0;
        (190..=215).contains(&r) && (190..=215).contains(&g) && (190..=218).contains(&b) && r.max(g).max(b) - r.min(g).min(b) < 7
    };
    let mut debut: Option<(u32, u32, u32)> = None; // première ligne, x min, x max
    for y in h * 30 / 100..h * 88 / 100 {
        // tous les pixels gris de la ligne (le texte « OK » coupe le bouton en deux)
        let (mut n, mut mx0, mut mx1) = (0u32, u32::MAX, 0u32);
        for x in l * 3 / 100..l * 97 / 100 {
            if gris(img.get_pixel(x, y)) {
                n += 1;
                (mx0, mx1) = (mx0.min(x), mx1.max(x));
            }
        }
        if n as f64 >= 0.55 * l as f64 {
            let d = debut.get_or_insert((y, mx0, mx1));
            (d.1, d.2) = (d.1.min(mx0), d.2.max(mx1));
        } else if let Some((d, x0, x1)) = debut.take() {
            let haut = (y - d) as f64 / h as f64;
            let dessus = img.get_pixel((x0 + x1) / 2, d.saturating_sub(h / 100)).0;
            if (0.04..=0.10).contains(&haut) && dessus.iter().all(|&v| v >= 222) {
                return Some(((x0 + x1) as f64 / 2.0 / l as f64, (d + y) as f64 / 2.0 / h as f64));
            }
        }
    }
    None
}

// ── « Activer l'automatisation de l'IU » (Réglages › Développement) ────────────────────────────────────────

fn vert_interrupteur(p: &image::Rgb<u8>) -> bool {
    let [r, g, b] = p.0;
    g > 170 && r < 110 && b < 150 && g as i32 - r as i32 > 90
}

/// Piste éteinte : (197,197,199) sur le SE 4E5F60, (233,233,234) sur Exemple (iPhone XS, iOS 27, 2026-12-14). Pas la
/// marge de la page (242,242,247) ni le blanc de la carte.
fn gris_interrupteur(p: &image::Rgb<u8>) -> bool {
    let [r, g, b] = p.0;
    (184..=238).contains(&r) && (184..=238).contains(&g) && (184..=239).contains(&b) && r.max(g).max(b) - r.min(g).min(b) < 9
}

/// Le premier interrupteur de la page, de haut en bas (sur iOS 27, celui de l'automatisation de l'IU) : (allumé,
/// centre). Mesuré sur le SE 4E5F60 : piste grise (197,197,199) éteint, verte (52,200,90) allumé. Une piste, c'est
/// un bloc à droite de 10 à 25 % de la largeur sur 2,5 à 7 % de la hauteur (plus longue suite de pixels de piste
/// de chaque ligne), rempli à 40 % au moins (la pastille blanche en prend une part), posé sur une carte de Réglages :
/// blanche (ou gris foncé en mode sombre) juste à sa gauche, d'une autre couleur que la marge de la page. Ni un chevron, ni un séparateur, ni la batterie de la
/// barre d'état, ni un widget de l'écran d'accueil (2026-12-13 : vu à tort sur l'accueil du SE avant ce filtre).
pub fn interrupteur(img: &image::RgbImage) -> Option<(bool, (f64, f64))> {
    let (l, h) = (img.width(), img.height());
    let (x0, x1) = (l * 60 / 100, l * 98 / 100);
    let min_ligne = (l as f64 * 0.05) as u32;
    // couleur de carte juste à gauche de la piste (le texte de la ligne est plus à gauche), marge de la page à 2 %
    let carte = |x: u32, y: u32| {
        let c = img.get_pixel(x, y).0;
        let m = img.get_pixel(l * 2 / 100, y).0;
        let clair = c.iter().all(|&v| v >= 248);
        let sombre = c.iter().all(|&v| (18..=48).contains(&v));
        let ecart: i32 = (0..3).map(|k| (c[k] as i32 - m[k] as i32).abs()).sum();
        (clair || sombre) && ecart > 6
    };
    let mut bloc: Option<(u32, u32, u32, u64, u64, f64)> = None; // début, x min, x max, verts, gris, somme x
    for y in h * 8 / 100..h * 75 / 100 {
        // la plus longue suite de pixels de piste sur la ligne : le bord gris d'un texte n'en fait que de courtes
        let (mut v, mut g, mut sxl, mut bx0, mut bx1) = (0u32, 0u32, 0f64, 0u32, 0u32);
        let (mut cv, mut cg, mut csx, mut cx0) = (0u32, 0u32, 0f64, x0);
        for x in x0..=x1 {
            let p = (x < x1).then(|| img.get_pixel(x, y));
            let (vert, gris) = p.map_or((false, false), |p| (vert_interrupteur(p), gris_interrupteur(p)));
            if vert || gris {
                if cv + cg == 0 {
                    cx0 = x;
                }
                cv += vert as u32;
                cg += gris as u32;
                csx += x as f64;
            } else {
                if cv + cg > v + g {
                    (v, g, sxl, bx0, bx1) = (cv, cg, csx, cx0, x - 1);
                }
                (cv, cg, csx) = (0, 0, 0.0);
            }
        }
        if v + g >= min_ligne {
            let b = bloc.get_or_insert((y, u32::MAX, 0, 0, 0, 0.0));
            (b.1, b.2) = (b.1.min(bx0), b.2.max(bx1));
            (b.3, b.4, b.5) = (b.3 + v as u64, b.4 + g as u64, b.5 + sxl);
        } else if let Some((d, bx0, bx1, verts, gris, sx)) = bloc.take() {
            let (haut, large) = ((y - d) as f64 / h as f64, (bx1 + 1 - bx0) as f64 / l as f64);
            let n = verts + gris;
            let plein = n as f64 >= 0.4 * (bx1 + 1 - bx0) as f64 * (y - d) as f64;
            let yc = (d + y) / 2;
            let xg = bx0.saturating_sub(l * 3 / 100);
            if (0.025..=0.07).contains(&haut) && (0.10..=0.25).contains(&large) && plein && carte(xg, yc) {
                return Some((verts > gris, (sx / n as f64 / l as f64, yc as f64 / h as f64)));
            }
        }
    }
    None
}

#[cfg(test)]
mod essais_image {
    use super::*;
    use image::{Rgb, RgbImage};

    fn page(fond: [u8; 3]) -> RgbImage {
        RgbImage::from_pixel(375, 667, Rgb(fond))
    }
    fn rect(img: &mut RgbImage, (x0, y0, x1, y1): (u32, u32, u32, u32), c: [u8; 3]) {
        for y in y0..y1 {
            for x in x0..x1 {
                img.put_pixel(x, y, Rgb(c));
            }
        }
    }
    const BLEU: [u8; 3] = [40, 128, 246];
    const ROUGE: [u8; 3] = [222, 60, 60];

    #[test]
    fn reperes_des_pages_du_profil() {
        // page du profil : capsule « Installer » en haut à droite, « Supprimer le profil » rouge centré
        let mut p = page([242, 242, 247]);
        rect(&mut p, (265, 37, 360, 80), BLEU);
        rect(&mut p, (90, 400, 285, 415), ROUGE);
        let (x, y) = bouton_haut_droite(&p).unwrap();
        assert!((x - 0.83).abs() < 0.02 && (y - 0.087).abs() < 0.01, "{x} {y}");
        assert_eq!(installer_rouge(&p), None, "« Supprimer le profil téléchargé » n'est pas la confirmation");
        assert_eq!(fermer_alerte(&p), None);
        // texte bleu (lien) : pas un bouton
        let mut t = page([242, 242, 247]);
        for x in (30..250).step_by(3) {
            rect(&mut t, (x, 200, x + 1, 215), BLEU);
        }
        assert_eq!(fermer_alerte(&t), None);
        assert_eq!(bouton_haut_droite(&page([255, 255, 255])), None);
        // confirmation : « Installer » rouge à droite
        let mut c = page([120, 120, 124]);
        rect(&mut c, (215, 392, 275, 405), ROUGE);
        let (x, _) = installer_rouge(&c).unwrap();
        assert!(x > 0.6);
    }

    #[test]
    fn alertes_refermees_par_le_bon_bouton() {
        // « Profil téléchargé » : Fermer sur toute la largeur
        let mut a = page([120, 120, 124]);
        rect(&mut a, (45, 358, 330, 398), BLEU);
        let (x, _) = fermer_alerte(&a).unwrap();
        assert!((x - 0.5).abs() < 0.02);
        // « Terminer de configurer » : OK bleu à droite → Plus tard, à gauche
        let mut b = page([120, 120, 124]);
        rect(&mut b, (45, 368, 185, 408), [200, 200, 204]);
        rect(&mut b, (195, 368, 335, 408), BLEU);
        let (x, y) = fermer_alerte(&b).unwrap();
        assert!(x < 0.4 && (y - 0.582).abs() < 0.01, "{x} {y}");
    }

    #[test]
    fn carte_du_profil_telecharge() {
        for (fond, carte) in [([242, 242, 247], [255, 255, 255]), ([0, 0, 0], [28, 28, 30])] {
            let mut p = page(fond);
            rect(&mut p, (16, 90, 359, 140), carte);
            rect(&mut p, (16, 290, 359, 352), carte);
            let (x, y) = carte_du_profil(&p, false).unwrap();
            assert!(x == 0.5 && (y - 321.0 / 667.0).abs() < 0.01, "{y}");
            // profils installés en dessous (deux lignes, un séparateur) : la carte d'avant
            rect(&mut p, (16, 400, 359, 500), carte);
            rect(&mut p, (60, 450, 359, 451), [200, 200, 204]);
            let (_, y) = carte_du_profil(&p, true).unwrap();
            assert!((y - 321.0 / 667.0).abs() < 0.01, "{y}");
            assert_eq!(carte_du_profil(&page(fond), false), None);
        }
    }

    #[test]
    fn interrupteur_de_l_automatisation() {
        // page Développement (375 × 667) : carte blanche, piste à droite, pastille blanche ; plus bas un séparateur
        // gris sur toute la largeur et un chevron « › » gris (ni l'un ni l'autre n'est un interrupteur)
        for (piste, allume) in [([197, 197, 199], false), ([233, 233, 234], false), ([52, 200, 90], true)] {
            let mut p = page([243, 242, 248]);
            rect(&mut p, (16, 212, 359, 262), [255, 255, 255]);
            rect(&mut p, (278, 224, 341, 252), piste);
            let pastille = if allume { (314, 226, 339, 250) } else { (280, 226, 305, 250) };
            rect(&mut p, pastille, [255, 255, 255]);
            rect(&mut p, (16, 380, 359, 381), [198, 198, 200]);
            rect(&mut p, (330, 400, 334, 412), [196, 196, 199]);
            let (a, (x, y)) = interrupteur(&p).unwrap();
            assert_eq!(a, allume);
            assert!((x - 0.83).abs() < 0.04 && (y - 238.0 / 667.0).abs() < 0.01, "{x} {y}");
        }
        // batterie verte dans la barre d'état, pas d'interrupteur : rien
        let mut p = page([243, 242, 248]);
        rect(&mut p, (330, 4, 360, 18), [52, 200, 90]);
        rect(&mut p, (16, 380, 359, 381), [198, 198, 200]);
        assert_eq!(interrupteur(&p), None);
    }
}

/// Sur de vraies captures (dossier SCX_CAPTURES_PROFIL) : `cargo test -p scx-session captures_reelles -- --ignored --nocapture`
#[test]
#[ignore]
fn captures_reelles() {
    let Ok(d) = std::env::var("SCX_CAPTURES_PROFIL") else { return };
    let mut l: Vec<_> = std::fs::read_dir(d).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "png")).collect();
    l.sort();
    for p in l {
        let i = image::open(&p).unwrap().to_rgb8();
        println!("{:?}: haut-droite {:?} alerte {:?} rouge {:?} carte {:?} / {:?} interrupteur {:?} alerte grise {:?}", p.file_name().unwrap(), bouton_haut_droite(&i), fermer_alerte(&i), installer_rouge(&i), carte_du_profil(&i, false), carte_du_profil(&i, true), interrupteur(&i), alerte_bouton_gris(&i));
    }
}

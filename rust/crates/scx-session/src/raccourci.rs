//! Agir sur la connectivité par le raccourci « ios-scrcpy » (généré et signé par l'app sur le Mac de chacun : crates/scx-app/src/raccourci.rs) : mode Avion, Wi-Fi, données
//! cellulaires, Bluetooth, économie d'énergie, partage de connexion, VPN. iOS ne laisse aucune app basculer ces
//! réglages ; les actions officielles de Raccourcis, si.
//! Lancé par CoreDevice (shortcuts://run-shortcut), sans WDA ni toucher l'écran : le raccourci écrit son résultat
//! dans le presse-papiers, relu par la session. Le presse-papiers de l'iPhone et l'app qui était devant sont rendus.

use anyhow::{Result, anyhow, bail};
use std::time::{Duration, Instant};

pub const NOM: &str = "ios-scrcpy";

/// Réglages que le raccourci bascule (« <réglage>-oui » / « <réglage>-non »)
pub const REGLAGES: &[&str] = &["avion", "wifi", "donnees", "bluetooth", "economie", "partage"];

/// Services du système toujours marqués « au premier plan » : ce ne sont pas l'app que l'on regarde.
const TOUJOURS_DEVANT: &[&str] = &["com.apple.InputUI", "com.apple.CarPlayApp", "com.apple.springboard", "com.apple.shortcuts"];

/// Lien iCloud d'un raccourci (« Copier le lien iCloud » de Raccourcis) : le seul qu'iOS accepte d'importer ; un
/// fichier ou une autre adresse est refusé (« L'URL de raccourci fournie n'est pas valide »).
pub fn lien_valide(l: &str) -> bool {
    l.strip_prefix("https://www.icloud.com/shortcuts/").is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Le lien du raccourci de l'utilisateur, rangé par l'app dans la config de la ferme (« raccourci_icloud »).
/// Chacun crée le sien depuis son Mac, avec son compte : aucun lien commun.
pub fn lien_ferme() -> Option<String> {
    let l = crate::installation::config_ferme()?.get("raccourci_icloud")?.as_str()?.trim().to_owned();
    lien_valide(&l).then_some(l)
}

/// Les grands boutons bleus d'une capture (« Ajouter ce raccourci », « Toujours autoriser »…), de haut en bas :
/// centre (x, y) en fractions de l'écran. Bleu système d'iOS, au moins 60 % de la largeur : la vignette bleue du
/// raccourci, plus étroite, n'en est pas un.
pub fn boutons_bleus(png: &[u8]) -> Vec<(f64, f64)> {
    let Ok(im) = image::load_from_memory(png) else { return vec![] };
    let im = im.to_rgb8();
    let (l, h) = im.dimensions();
    let bleu = |x: u32, y: u32| {
        let p = im.get_pixel(x, y).0;
        p[2] > 200 && p[0] < 90 && (90..170).contains(&p[1])
    };
    let mut bandes: Vec<(u32, u32, u32, u32)> = vec![];
    let mut cours: Option<(u32, u32, u32, u32)> = None;
    for y in 0..h {
        let xs: Vec<u32> = (0..l).step_by(2).filter(|&x| bleu(x, y)).collect();
        if xs.len() as f64 * 2.0 > l as f64 * 0.6 {
            let (a, b) = (xs[0], xs[xs.len() - 1]);
            cours = Some(match cours {
                None => (y, y, a, b),
                Some((y0, _, a0, b0)) => (y0, y, a0.min(a), b0.max(b)),
            });
        } else if let Some(c) = cours.take() {
            bandes.push(c);
        }
    }
    bandes.extend(cours);
    bandes
        .into_iter()
        .filter(|(y0, y1, _, _)| (y1 - y0) as f64 > h as f64 * 0.015)
        .map(|(y0, y1, a, b)| ((a + b) as f64 / 2.0 / l as f64, (y0 + y1) as f64 / 2.0 / h as f64))
        .collect()
}

/// Commande acceptée par le raccourci ?
pub fn commande_valide(c: &str) -> bool {
    c == "etat"
        || c == "vpn-connecter"
        || c == "vpn-deconnecter"
        || c.rsplit_once('-').is_some_and(|(r, v)| REGLAGES.contains(&r) && (v == "oui" || v == "non"))
}

/// L'app au premier plan d'après les instruments (clé foregroundRunning). None : écran d'accueil ou verrouillé.
pub fn premier_plan(processus: &[plist::Dictionary]) -> Option<String> {
    devant(processus).into_iter().next()
}

/// Toutes les apps marquées au premier plan (pour le journal : plusieurs services peuvent l'être)
pub fn devant(processus: &[plist::Dictionary]) -> Vec<String> {
    processus
        .iter()
        .filter(|p| p.get("isApplication").and_then(|v| v.as_boolean()) == Some(true))
        .filter(|p| p.get("foregroundRunning").and_then(|v| v.as_boolean()) == Some(true))
        .filter(|p| !p.get("realAppName").and_then(|v| v.as_string()).unwrap_or("").starts_with("/System/Library/CoreServices/"))
        .filter_map(|p| p.get("bundleIdentifier").and_then(|v| v.as_string()))
        .filter(|b| !TOUJOURS_DEVANT.contains(b))
        // rendus de widgets, vues et extensions du système : marqués devant sans être l'app regardée (rouverts,
        // ils laissaient un écran noir)
        .filter(|b| !(b.starts_with("com.apple.") && ["WidgetRenderer", "ViewService", "Extension"].iter().any(|m| b.contains(m))))
        .map(str::to_owned)
        .collect()
}

/// L'app au premier plan (None dans Some : écran d'accueil ; None : instruments muets). Les instruments passent par
/// un tunnel qui ne change pas de fil : interrogés sur un fil à part.
pub async fn app_devant(iphone: &scx_device::Iphone) -> Option<Option<String>> {
    let iphone = iphone.clone();
    let tache = tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
        rt.block_on(async { tokio::time::timeout(Duration::from_secs(8), iphone.processus_bruts()).await.ok()?.ok() })
    });
    let l = tache.await.ok().flatten()?;
    let d = devant(&l);
    crate::session::journal(&format!("raccourci : au premier plan {}", if d.is_empty() { "rien (accueil)".into() } else { d.join(", ") }));
    Some(d.into_iter().next())
}

/// Réponse du raccourci : « ios-scrcpy:ok:<commande> » ou « ios-scrcpy:etat\nclé=valeur… »
pub fn lire_reponse(texte: &str, commande: &str) -> Option<serde_json::Value> {
    if commande == "etat" {
        let corps = texte.strip_prefix("ios-scrcpy:etat")?;
        let mut m = serde_json::Map::new();
        for l in corps.lines() {
            if let Some((k, v)) = l.split_once('=') {
                m.insert(k.trim().to_owned(), serde_json::Value::String(v.trim().to_owned()));
            }
        }
        return Some(serde_json::Value::Object(m));
    }
    (texte.trim() == format!("ios-scrcpy:ok:{commande}")).then(|| serde_json::json!({"fait": commande}))
}

/// Borne une opération du doigt (presse-papiers, URL) : un iPhone verrouillé peut ne jamais répondre.
async fn borne<T>(f: impl std::future::Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(Duration::from_secs(4), f).await.map_err(|_| anyhow!("l'iPhone ne répond pas"))?
}

/// Lance le raccourci avec cette commande et attend sa réponse (20 s au plus). L'iPhone doit être déverrouillé
/// (la session s'en charge avant) : verrouillé, iOS demande le code avant d'ouvrir Raccourcis.
pub async fn executer(iphone: &scx_device::Iphone, d: &crate::doigt::Doigt, commande: &str) -> Result<serde_json::Value> {
    if !commande_valide(commande) {
        bail!("commande inconnue du raccourci : {commande}");
    }
    let avant = app_devant(iphone).await;
    // le presse-papiers sert de boîte aux lettres : marqué, puis rendu tel qu'il était
    // (un marqueur resté d'un essai interrompu n'est pas remis)
    let ancien = borne(d.presse_lire()).await.ok().filter(|t| !t.starts_with("ios-scrcpy:"));
    let marque = format!("ios-scrcpy:attente:{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
    borne(d.presse_ecrire(&marque)).await?;
    let url = format!("shortcuts://run-shortcut?name={NOM}&input=text&text={commande}");
    let lance = borne(d.url("com.apple.shortcuts", &url)).await;
    let debut = Instant::now();
    let mut reponse = None;
    if lance.is_ok() {
        while debut.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(400)).await;
            // seule une réponse du raccourci compte (pas un ancien contenu relu)
            if let Ok(t) = borne(d.presse_lire()).await
                && t != marque
                && (t.starts_with("ios-scrcpy:ok:") || t.starts_with("ios-scrcpy:etat"))
            {
                reponse = Some(t);
                break;
            }
        }
    }
    if let Some(a) = &ancien {
        let _ = borne(d.presse_ecrire(a)).await;
    }
    match avant {
        Some(Some(b)) => {
            let _ = borne(d.app(&b)).await;
        }
        Some(None) => {
            let _ = borne(d.bouton("accueil")).await;
        }
        None => {}
    }
    lance?;
    let t = reponse.ok_or_else(|| {
        anyhow!("le raccourci « {NOM} » n'a pas répondu en 20 s : est-il installé sur cet iPhone, et l'iPhone déverrouillé ?")
    })?;
    lire_reponse(&t, commande).ok_or_else(|| anyhow!("réponse inattendue du raccourci : {}", t.chars().take(120).collect::<String>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(bundle: &str, chemin: &str, devant: bool) -> plist::Dictionary {
        let mut d = plist::Dictionary::new();
        d.insert("isApplication".into(), true.into());
        d.insert("bundleIdentifier".into(), bundle.into());
        d.insert("realAppName".into(), chemin.into());
        if devant {
            d.insert("foregroundRunning".into(), true.into());
        }
        d
    }

    #[test]
    fn premier_plan_ignore_les_services_toujours_devant() {
        let l = vec![
            p("com.apple.CarPlayApp", "/System/Library/CoreServices/CarPlay.app/CarPlay", true),
            p("com.apple.InputUI", "/Applications/InputUI.app/InputUI", true),
            p("com.apple.Preferences", "/Applications/Preferences.app/Preferences", false),
            p("com.apple.chrono.WidgetRenderer-Default", "/System/Library/PrivateFrameworks/X/WidgetRenderer", true),
            p("com.burbn.instagram", "/var/containers/Bundle/Application/X/Instagram.app/Instagram", true),
        ];
        assert_eq!(premier_plan(&l).as_deref(), Some("com.burbn.instagram"));
        assert_eq!(premier_plan(&l[..4]), None, "écran d'accueil : aucune app devant");
    }

    fn capture(boutons: &[(u32, u32, u32, u32)]) -> Vec<u8> {
        let mut im = image::RgbImage::from_pixel(750, 1334, image::Rgb([242, 242, 247]));
        for &(x0, y0, x1, y1) in boutons {
            for y in y0..y1 {
                for x in x0..x1 {
                    im.put_pixel(x, y, image::Rgb([10, 132, 255]));
                }
            }
        }
        let mut png = std::io::Cursor::new(vec![]);
        im.write_to(&mut png, image::ImageFormat::Png).unwrap();
        png.into_inner()
    }

    #[test]
    fn boutons_de_la_fiche_et_de_la_demande_d_acces() {
        // fiche du raccourci : la vignette bleue (étroite) n'est pas un bouton, « Ajouter ce raccourci » si
        let fiche = boutons_bleus(&capture(&[(185, 315, 485, 515), (48, 1192, 700, 1285)]));
        assert_eq!(fiche.len(), 1);
        assert!((fiche[0].0 - 0.499).abs() < 0.01 && (fiche[0].1 - 0.928).abs() < 0.01, "{fiche:?}");
        // demande d'accès au presse-papiers : « Toujours autoriser » est le dernier
        let demande = boutons_bleus(&capture(&[(46, 760, 702, 867), (46, 892, 702, 999), (46, 1024, 728, 1131)]));
        assert_eq!(demande.len(), 3);
        assert!((demande[2].1 - 0.808).abs() < 0.01);
        assert!(boutons_bleus(&capture(&[])).is_empty());
        assert!(boutons_bleus(b"pas une image").is_empty());
    }

    #[test]
    fn liens_icloud() {
        assert!(lien_valide("https://www.icloud.com/shortcuts/9543fd5872ce42d8adbcb14601473f9b"));
        assert!(!lien_valide("https://www.icloud.com/shortcuts/9543fd58"));
        assert!(!lien_valide("https://example.com/shortcuts/9543fd5872ce42d8adbcb14601473f9b"));
        assert!(!lien_valide("data:application/octet-stream;base64,QUVBMQ=="));
    }

    #[test]
    fn commandes_et_reponses() {
        assert!(commande_valide("wifi-non") && commande_valide("etat") && commande_valide("vpn-connecter"));
        assert!(!commande_valide("wifi") && !commande_valide("rm-oui") && !commande_valide("wifi-peut-etre"));
        assert_eq!(lire_reponse("ios-scrcpy:ok:avion-oui", "avion-oui").unwrap()["fait"], "avion-oui");
        assert!(lire_reponse("ios-scrcpy:ok:avion-oui", "avion-non").is_none());
        let e = lire_reponse("ios-scrcpy:etat\nwifi_reseau=Maison\nbatterie=80\n", "etat").unwrap();
        assert_eq!(e["wifi_reseau"], "Maison");
        assert_eq!(e["batterie"], "80");
    }
}

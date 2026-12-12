//! Agir sur la connectivité par le raccourci « ios-scrcpy » (raccourci/generer.py) : mode Avion, Wi-Fi, données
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

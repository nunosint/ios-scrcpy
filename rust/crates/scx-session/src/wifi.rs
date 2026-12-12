//! Wi-Fi de base de la ferme (« wifi » de ferme.json : nom et mot de passe) : un profil de configuration posé par
//! USB, puis validé dans Réglages par WDA (bouton « Installer », code de l'iPhone au doigt HID). L'iPhone rejoint
//! ensuite ce réseau tout seul, à chaque fois. Ni Raccourcis (aucune action ne rejoint un réseau) ni supervision.

use crate::preparer::elements;
use serde_json::Value;

/// Le Wi-Fi réglé pour la ferme : (nom, mot de passe), None s'il n'y en a pas.
pub fn reglage_ferme() -> Option<(String, String)> {
    let c = crate::installation::config_ferme()?;
    let w = c.get("wifi")?;
    let nom = w.get("nom")?.as_str()?.trim().to_owned();
    (!nom.is_empty()).then(|| (nom, w.get("mdp").and_then(|m| m.as_str()).unwrap_or("").to_owned()))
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
}

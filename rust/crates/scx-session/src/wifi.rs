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

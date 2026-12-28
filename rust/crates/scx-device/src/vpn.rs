//! L'app « tunnel » d'un iPhone, par le câble : la poser, lui donner son proxy, lire ce qu'elle fait vraiment.
//! Tout le trafic de l'iPhone sort alors par ce proxy, ou pas du tout (crates/scx-tunnel, wda/tunnel).
//!
//! La première fois, iOS demande l'autorisation d'ajouter un VPN : c'est l'app, à l'écran, qui la déclenche. Ensuite
//! tout passe par le port de l'extension (18427, sur la boucle locale de l'iPhone), sans rien ouvrir.

use crate::Iphone;
use anyhow::{Context, Result, anyhow, bail};
use idevice::IdeviceService;
use idevice::afc::AfcClient;
use idevice::afc::opcode::AfcFopenMode;
use idevice::house_arrest::HouseArrestClient;
use idevice::installation_proxy::InstallationProxyClient;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const APP_TUNNEL: &str = "com.nunosint.iphonecontrol.tunnel";
/// Port des commandes de l'extension (scx-tunnel : moteur::PORT_COMMANDES).
pub const PORT: u16 = 18427;

/// Version de l'app livrée (crates/scx-tunnel/Cargo.toml) : un iPhone qui en a une autre se met à jour à la demande.
pub const VERSION: &str = "1.0.1";

/// Un proxy tel que saisi : vérifié avant d'aller sur l'iPhone.
pub fn proxy_valide(p: &Value) -> Result<(), &'static str> {
    let texte = |c: &str| p[c].as_str().unwrap_or_default();
    let hote = texte("hote").trim();
    if hote.is_empty() || hote.contains(['/', '@', ' ']) || hote.chars().any(char::is_control) {
        return Err("hôte du proxy : seulement le nom ou l'adresse, sans http://");
    }
    if !p["port"].as_u64().is_some_and(|n| (1..=65535).contains(&n)) {
        return Err("port du proxy : un nombre de 1 à 65535");
    }
    if texte("utilisateur").contains(':') || [texte("utilisateur"), texte("mdp")].iter().any(|t| t.chars().any(char::is_control)) {
        return Err("identifiant ou mot de passe du proxy illisible");
    }
    Ok(())
}

/// Avec l'adresse IP de l'hôte trouvée ici : l'iPhone n'a pas à la demander à son réseau.
async fn avec_adresses(proxy: &Value) -> Result<Value> {
    let mut p = proxy.clone();
    let hote = p["hote"].as_str().unwrap_or_default().trim().to_owned();
    if hote.parse::<std::net::IpAddr>().is_err() {
        let r = tokio::time::timeout(Duration::from_secs(8), tokio::net::lookup_host((hote.as_str(), 443))).await;
        let l: Vec<String> = r.ok().and_then(Result::ok).into_iter().flatten().map(|a| a.ip().to_string()).collect();
        if l.is_empty() {
            bail!("l'hôte du proxy « {hote} » n'existe pas");
        }
        p["adresses"] = json!(l);
    }
    Ok(p)
}

impl Iphone {
    /// Version de l'app tunnel installée. None : absente.
    pub async fn version_tunnel(&self) -> Result<Option<String>> {
        let apps = InstallationProxyClient::connect(&*self.provider).await?.get_apps(None, Some(vec![APP_TUNNEL.to_owned()])).await?;
        Ok(apps.get(APP_TUNNEL).map(|a| {
            a.as_dictionary().and_then(|d| d.get("CFBundleShortVersionString")).and_then(|v| v.as_string()).unwrap_or("?").to_owned()
        }))
    }

    /// L'app se remplace ou se désinstalle seulement une fois le tunnel retiré par l'app elle-même. Sinon iOS garde son
    /// blocage anti-fuite sans plus personne pour le lever : l'iPhone reste sans internet, même VPN supprimé, jusqu'à
    /// son redémarrage (défaut d'iOS avec includeAllNetworks, vu sur un SE en iOS 27.3).
    pub async fn tunnel_remplacable(&self) -> Result<()> {
        if self.version_tunnel().await?.is_none() || self.etape_tunnel().await?.is_some_and(|(e, _)| e == "retire") {
            return Ok(());
        }
        bail!("retire d'abord le tunnel de cet iPhone : sinon iOS le laisserait sans internet jusqu'à son redémarrage")
    }

    /// Installe l'app, si `tunnel_remplacable`. `suivre` reçoit la progression, en pour cent.
    pub async fn installer_tunnel(&self, ipa: &Path, suivre: impl Fn(u64)) -> Result<()> {
        self.tunnel_remplacable().await?;
        let suivre = &suivre;
        let pose = idevice::utils::installation::install_package_with_callback(&*self.provider, ipa, None, |(p, ())| async move { suivre(p) }, ());
        tokio::time::timeout(Duration::from_secs(120), pose).await.map_err(|_| anyhow!("installation : pas de réponse en 2 min"))?
            .context("installation de l'app tunnel")
    }

    /// Remonte un tunnel déjà autorisé, sans rien changer à l'écran. En attendant, iOS bloque tout.
    pub async fn relancer_tunnel(&self, jeton: &str) -> Result<()> {
        let fin = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let ouverte = self.lancer_app(APP_TUNNEL, true, true, None).await;
            // non validée par iOS : insister empilerait des alertes sur l'écran
            if ouverte.as_ref().is_err_and(|e| format!("{e:#}").contains("validé")) {
                return ouverte;
            }
            for _ in 0..4 {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if self.commander_tunnel(jeton, "etat", None).await.is_ok() {
                    return Ok(());
                }
            }
            if tokio::time::Instant::now() > fin {
                ouverte?;
                bail!("le tunnel ne remonte pas");
            }
        }
    }

    /// Une commande à l'extension. Erreur si le tunnel ne tourne pas.
    pub async fn commander_tunnel(&self, jeton: &str, commande: &str, proxy: Option<&Value>) -> Result<Value> {
        let mut d = json!({"commande": commande, "jeton": jeton});
        if let Some(p) = proxy {
            d["proxy"] = avec_adresses(p).await?;
        }
        let echange = async {
            let mut s = self.provider.connect(PORT).await.context("tunnel arrêté sur l'iPhone")?
                .get_socket().ok_or_else(|| anyhow!("connexion sans socket"))?;
            s.write_all(format!("{d}\n").as_bytes()).await?;
            s.flush().await?;
            let mut r = Vec::new();
            s.take(64 * 1024).read_to_end(&mut r).await?;
            serde_json::from_slice::<Value>(&r).context("réponse du tunnel illisible")
        };
        let delai = Duration::from_secs(if commande == "verifier" { 40 } else { 8 });
        let r = tokio::time::timeout(delai, echange).await.map_err(|_| anyhow!("le tunnel ne répond pas"))??;
        // « verifier » rend l'état ET l'erreur : l'appelant montre les deux
        match r["erreur"].as_str() {
            Some(e) if r.get("version").is_none() => bail!("{e}"),
            _ => Ok(r),
        }
    }

    async fn dossier_tunnel(&self) -> Result<AfcClient> {
        HouseArrestClient::connect(&*self.provider).await?.vend_container(APP_TUNNEL).await.context("dossier de l'app tunnel")
    }

    /// Donne la configuration à l'app et l'ouvre à l'écran (iPhone déverrouillé). iOS peut alors demander
    /// l'autorisation : la suite se lit dans `etape_tunnel`. `proxy` None : retire le tunnel.
    pub async fn regler_tunnel(&self, jeton: &str, proxy: Option<&Value>) -> Result<()> {
        if proxy.is_some() && self.sur_wifi().await == Some(false) {
            bail!("l'iPhone n'est pas en Wi-Fi : iOS doit joindre Apple pour valider l'app du tunnel");
        }
        let c = match proxy {
            Some(p) => json!({"action": "poser", "proxy": avec_adresses(p).await?, "jeton": jeton}),
            None => json!({"action": "retirer"}),
        };
        let mut afc = self.dossier_tunnel().await?;
        let _ = afc.remove("/Documents/etat.json").await;
        // déposée sous un autre nom puis renommée : l'app, ouverte, ne lit jamais un fichier à moitié écrit
        let mut f = afc.open("/Documents/commande.depot", AfcFopenMode::WrOnly).await?;
        f.write_entire(c.to_string().as_bytes()).await?;
        f.close().await?;
        afc.rename("/Documents/commande.depot", "/Documents/commande.json").await.context("commande déposée")?;
        // juste après l'installation, iOS vérifie l'app chez Apple : il la refuse quelques secondes. Chaque refus laisse
        // une alerte à l'écran, d'où un seul nouvel essai
        let mut r = Ok(());
        for _ in 0..2 {
            r = self.lancer_app(APP_TUNNEL, false, false, None).await;
            if !r.as_ref().is_err_and(|e| format!("{e:#}").contains("validé")) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(8)).await;
        }
        r
    }

    /// Où en est l'app : « autorisation », « pose », « retire », « trousseau », « echec ». None : pas encore lue.
    pub async fn etape_tunnel(&self) -> Result<Option<(String, String)>> {
        let mut afc = self.dossier_tunnel().await?;
        let Ok(mut f) = afc.open("/Documents/etat.json", AfcFopenMode::RdOnly).await else { return Ok(None) };
        let d = f.read_entire().await?;
        let _ = f.close().await;
        let v: Value = serde_json::from_slice(&d)?;
        let t = |c: &str| v[c].as_str().unwrap_or_default().to_owned();
        Ok(Some((t("etape"), t("erreur"))))
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn version_livree() {
        assert!(include_str!("../../scx-tunnel/Cargo.toml").contains(&format!("version = \"{VERSION}\"")));
    }

    #[test]
    fn proxys_refuses() {
        assert!(proxy_valide(&json!({"hote": "p.exemple.fr", "port": 8080, "utilisateur": "u", "mdp": "a:b"})).is_ok());
        for faux in [json!(null), json!({"hote": "http://x", "port": 1}), json!({"hote": "x"}), json!({"hote": "x", "port": 0}),
            json!({"hote": "x", "port": 80000}), json!({"hote": "x", "port": 1, "utilisateur": "a:b"}), json!({"hote": "x", "port": 1, "mdp": "a\nb"})] {
            assert!(proxy_valide(&faux).is_err(), "{faux}");
        }
    }

    #[tokio::test]
    async fn adresse_ip_laissee_telle_quelle() {
        let p = json!({"hote": "203.0.113.4", "port": 1});
        assert_eq!(avec_adresses(&p).await.unwrap(), p);
        assert_eq!(avec_adresses(&json!({"hote": "localhost", "port": 1})).await.unwrap()["adresses"].as_array().map(|a| !a.is_empty()), Some(true));
    }
}

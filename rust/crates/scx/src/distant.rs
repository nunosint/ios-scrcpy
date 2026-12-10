//! Une session en cours (scx session, ou ios_scrcpy.py), pilotée par son API HTTP : comme `--distant` de la V1.
//! L'adresse peut porter le jeton (`http://hote:port?jeton=…`) ; il n'est jamais affiché.

use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

pub struct Session {
    /// schéma, hôte et port : `http://hote:port`
    base: String,
    jeton: Option<String>,
    client: reqwest::Client,
}

impl std::fmt::Display for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.base) // sans le jeton
    }
}

/// `hote:port`, `http://hote:port/?jeton=…` → (base, jeton). Sans port : 8700, comme la V1.
pub fn analyser_adresse(texte: &str) -> Result<(String, Option<String>)> {
    let texte = texte.trim();
    if texte.is_empty() {
        bail!("adresse de session vide");
    }
    let avec_schema = if texte.contains("://") { texte.to_owned() } else { format!("http://{texte}") };
    let (schema, reste) = avec_schema.split_once("://").unwrap_or(("http", &avec_schema));
    if schema != "http" && schema != "https" {
        bail!("adresse de session : http ou https attendu");
    }
    let (avant, requete) = match reste.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        None => (reste, None),
    };
    let hote = avant.split('/').next().unwrap_or("").trim_end_matches('/');
    if hote.is_empty() {
        bail!("adresse de session sans hôte");
    }
    // [::1]:8701 ou hote:8701 : un port après le dernier « : » hors crochets
    let a_un_port = match hote.rfind(']') {
        Some(i) => hote[i..].contains(':'),
        None => hote.contains(':'),
    };
    let hote = if a_un_port { hote.to_owned() } else { format!("{hote}:8700") };
    let jeton = requete.and_then(|q| {
        q.split('&').find_map(|p| p.strip_prefix("jeton=")).filter(|j| !j.is_empty()).map(str::to_owned)
    });
    Ok((format!("{schema}://{hote}"), jeton))
}

/// La session d'un iPhone de la ferme : port dans ferme.json, jeton dans journaux/jetons.json (même règle que le
/// chef de ferme). Adresse locale : la commande tourne sur la machine de la ferme.
pub fn depuis_ferme(config: &Path, udid: &str) -> Result<(String, Option<String>)> {
    let ferme: Value = serde_json::from_slice(&std::fs::read(config).with_context(|| format!("{} illisible", config.display()))?)
        .context("ferme.json : JSON invalide")?;
    let telephones = ferme["telephones"].as_array().ok_or_else(|| anyhow!("ferme.json : pas de « telephones »"))?;
    let (index, ligne) = telephones
        .iter()
        .enumerate()
        .find(|(_, t)| t["udid"].as_str() == Some(udid))
        .ok_or_else(|| anyhow!("{udid} n'est pas dans {}", config.display()))?;
    let port = ligne["port"].as_u64().unwrap_or(8750 + 10 * index as u64);
    let base = config.parent().unwrap_or(Path::new("."));
    let journaux = match ferme["journaux"].as_str() {
        Some(j) => scx_ferme::chemin(j),
        None => base.join("journaux"),
    };
    let jetons: Value = std::fs::read(journaux.join("jetons.json"))
        .ok()
        .and_then(|o| serde_json::from_slice(&o).ok())
        .unwrap_or(Value::Null);
    Ok((format!("http://127.0.0.1:{port}"), jetons[udid].as_str().map(str::to_owned)))
}

impl Session {
    pub fn nouvelle(base: String, jeton: Option<String>) -> Result<Session> {
        // Même fournisseur que scx-apple et idevice (ring) ; un seul par processus.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
        let client = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .context("client HTTP")?;
        Ok(Session { base, jeton, client })
    }

    fn url(&self, chemin: &str) -> String {
        match &self.jeton {
            Some(j) => format!("{}{chemin}{}jeton={j}", self.base, if chemin.contains('?') { "&" } else { "?" }),
            None => format!("{}{chemin}", self.base),
        }
    }

    /// Le message d'une erreur reqwest, sans l'adresse (elle porte le jeton).
    fn injoignable(&self, e: reqwest::Error) -> anyhow::Error {
        let e = e.without_url();
        let raison = if e.is_connect() {
            "connexion refusée ou hôte injoignable".to_owned()
        } else if e.is_timeout() {
            "pas de réponse".to_owned()
        } else {
            e.to_string()
        };
        anyhow!("session injoignable sur {} : {raison}", self.base)
    }

    async fn reponse(&self, r: reqwest::Response) -> Result<Value> {
        let code = r.status();
        let texte = r.text().await.map_err(|e| self.injoignable(e))?;
        let v: Value = serde_json::from_str(&texte).unwrap_or(Value::Null);
        if let Some(e) = v["erreur"].as_str() {
            bail!("refusé par la session {} : {e}", self.base);
        }
        if !code.is_success() {
            let indice = if code.as_u16() == 403 && self.jeton.is_none() { " (jeton manquant : ?jeton=… dans l'adresse)" } else { "" };
            bail!("refusé par la session {} : HTTP {}{indice}", self.base, code.as_u16());
        }
        if v.is_null() {
            bail!("réponse illisible de la session {}", self.base);
        }
        Ok(v)
    }

    pub async fn get(&self, chemin: &str) -> Result<Value> {
        let r = self
            .client
            .get(self.url(chemin))
            .timeout(std::time::Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| self.injoignable(e))?;
        self.reponse(r).await
    }

    /// Les ordres sont acceptés seulement « depuis la page » : on donne l'origine de la session elle-même.
    pub async fn post(&self, chemin: &str, corps: &Value) -> Result<Value> {
        let r = self
            .client
            .post(self.url(chemin))
            .header("Origin", &self.base)
            .header("Content-Type", "application/json")
            .body(corps.to_string())
            .timeout(std::time::Duration::from_secs(120))
            .send()
            .await
            .map_err(|e| self.injoignable(e))?;
        self.reponse(r).await
    }

    /// Le flux vidéo (/flux), en continu.
    pub async fn flux(&self) -> Result<reqwest::Response> {
        let r = self.client.get(self.url("/flux")).send().await.map_err(|e| self.injoignable(e))?;
        if !r.status().is_success() {
            let code = r.status().as_u16();
            bail!("flux refusé par la session {} : HTTP {code}", self.base);
        }
        Ok(r)
    }

    /// Le morceau suivant du flux ; None à la fin.
    pub async fn lire_flux(&self, r: &mut reqwest::Response) -> Result<Option<impl AsRef<[u8]> + use<>>> {
        r.chunk().await.map_err(|e| self.injoignable(e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adresses() {
        assert_eq!(analyser_adresse("10.0.0.2").unwrap(), ("http://10.0.0.2:8700".into(), None));
        assert_eq!(analyser_adresse("10.0.0.2:8701").unwrap(), ("http://10.0.0.2:8701".into(), None));
        assert_eq!(
            analyser_adresse("https://hote.ts.net:8443/?jeton=abc&x=1").unwrap(),
            ("https://hote.ts.net:8443".into(), Some("abc".into()))
        );
        assert_eq!(analyser_adresse("http://[::1]:8701?jeton=z").unwrap(), ("http://[::1]:8701".into(), Some("z".into())));
        assert_eq!(analyser_adresse("http://[::1]").unwrap().0, "http://[::1]:8700");
        assert!(analyser_adresse("ftp://x").is_err());
        assert!(analyser_adresse("  ").is_err());
    }

    #[test]
    fn jeton_jamais_affiche() {
        let s = Session::nouvelle("http://127.0.0.1:8701".into(), Some("secret".into())).unwrap();
        assert_eq!(s.to_string(), "http://127.0.0.1:8701");
        assert_eq!(s.url("/infos"), "http://127.0.0.1:8701/infos?jeton=secret");
        assert_eq!(s.url("/arbre?profondeur=8"), "http://127.0.0.1:8701/arbre?profondeur=8&jeton=secret");
    }

    #[test]
    fn session_de_la_ferme() {
        let d = std::env::temp_dir().join(format!("scx-ferme-essai-{}", std::process::id()));
        std::fs::create_dir_all(d.join("journaux")).unwrap();
        std::fs::write(
            d.join("ferme.json"),
            r#"{"telephones": [{"udid": "A", "port": 8701}, {"udid": "B"}]}"#,
        )
        .unwrap();
        std::fs::write(d.join("journaux/jetons.json"), r#"{"A": "ja"}"#).unwrap();
        assert_eq!(depuis_ferme(&d.join("ferme.json"), "A").unwrap(), ("http://127.0.0.1:8701".into(), Some("ja".into())));
        assert_eq!(depuis_ferme(&d.join("ferme.json"), "B").unwrap(), ("http://127.0.0.1:8760".into(), None));
        assert!(depuis_ferme(&d.join("ferme.json"), "C").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}

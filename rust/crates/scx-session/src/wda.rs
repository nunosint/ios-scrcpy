//! Client minimal de WebDriverAgent, par usbmux (port 8100 de l'iPhone), sans redirection de port.

use anyhow::{Context, Result, anyhow, bail};
use idevice::provider::IdeviceProvider;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const PORT_API: u16 = 8100;
pub const PORT_VIDEO: u16 = 9100;

/// Une requête HTTP/1.0 vers un port de l'iPhone : (code, corps).
pub async fn http(
    provider: &dyn IdeviceProvider,
    port: u16,
    methode: &str,
    chemin: &str,
    corps: Option<&[u8]>,
    delai: Duration,
) -> Result<(u16, Vec<u8>)> {
    let travail = async {
        let mut c = provider.connect(port).await.with_context(|| format!("port {port} de l'iPhone"))?;
        let corps = corps.unwrap_or(&[]);
        let mut req = format!(
            "{methode} {chemin} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            corps.len()
        )
        .into_bytes();
        req.extend_from_slice(corps);
        c.send_raw(&req).await?;
        let mut rep = Vec::new();
        let mut attendu: Option<usize> = None;
        loop {
            if let Some(n) = attendu
                && rep.len() >= n
            {
                break;
            }
            match c.read_any(262144).await {
                Ok(m) if m.is_empty() => break,
                Ok(m) => rep.extend(m),
                Err(_) if !rep.is_empty() => break,
                Err(e) => return Err(e.into()),
            }
            if attendu.is_none()
                && let Some(i) = rep.windows(4).position(|w| w == b"\r\n\r\n")
            {
                let tete = String::from_utf8_lossy(&rep[..i]).to_ascii_lowercase();
                if let Some(l) = tete.lines().find_map(|l| l.strip_prefix("content-length:")) {
                    attendu = l.trim().parse::<usize>().ok().map(|n| n + i + 4);
                }
            }
        }
        let i = rep.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(|| anyhow!("réponse HTTP vide"))?;
        let ligne = String::from_utf8_lossy(&rep[..i.min(64)]).to_string();
        let code = ligne.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        Ok((code, rep[i + 4..].to_vec()))
    };
    tokio::time::timeout(delai, travail).await.map_err(|_| anyhow!("{chemin} : pas de réponse en {} s", delai.as_secs()))?
}

pub struct Wda {
    provider: Arc<dyn IdeviceProvider>,
    sid: Mutex<Option<String>>,
    /// (largeur, hauteur) en points iOS
    pub taille: Mutex<Option<(f64, f64)>>,
    /// un ordre à la fois, dans l'ordre
    verrou: tokio::sync::Mutex<()>,
}

impl Wda {
    pub fn nouveau(provider: Arc<dyn IdeviceProvider>) -> Wda {
        Wda { provider, sid: Mutex::new(None), taille: Mutex::new(None), verrou: tokio::sync::Mutex::new(()) }
    }

    pub async fn appel(&self, methode: &str, chemin: &str, corps: Option<&Value>, delai: Duration) -> Result<Value> {
        let octets = corps.map(|c| c.to_string().into_bytes());
        let (code, rep) = http(&*self.provider, PORT_API, methode, chemin, octets.as_deref(), delai).await?;
        if code >= 400 {
            bail!("WDA {code} sur {chemin} : {}", String::from_utf8_lossy(&rep).chars().take(300).collect::<String>());
        }
        Ok(serde_json::from_slice(&rep).unwrap_or(json!({})))
    }

    pub async fn pret(&self, delai: Duration) -> bool {
        self.appel("GET", "/status", None, delai).await.is_ok()
    }

    async fn ouvrir_session(&self) -> Result<String> {
        if let Some(s) = self.sid.lock().unwrap().clone() {
            return Ok(s);
        }
        let rep = self.appel("POST", "/session", Some(&json!({"capabilities": {"alwaysMatch": {}}})), Duration::from_secs(30)).await?;
        let sid = rep["sessionId"].as_str().or(rep["value"]["sessionId"].as_str()).ok_or_else(|| anyhow!("session WDA sans numéro"))?.to_owned();
        let t = self.appel("GET", &format!("/session/{sid}/window/size"), None, Duration::from_secs(10)).await?;
        if let (Some(l), Some(h)) = (t["value"]["width"].as_f64(), t["value"]["height"].as_f64()) {
            *self.taille.lock().unwrap() = Some((l, h));
        }
        *self.sid.lock().unwrap() = Some(sid.clone());
        Ok(sid)
    }

    pub fn oublier_session(&self) {
        *self.sid.lock().unwrap() = None;
    }

    /// Appel dans la session ; si WDA a redémarré, la session est recréée une fois.
    pub async fn session(&self, methode: &str, chemin: &str, corps: Option<&Value>) -> Result<Value> {
        let _v = self.verrou.lock().await;
        for essai in 1..=2 {
            let sid = self.ouvrir_session().await?;
            match self.appel(methode, &format!("/session/{sid}{chemin}"), corps, Duration::from_secs(30)).await {
                Ok(v) => return Ok(v),
                Err(e) if essai == 1 && e.to_string().to_lowercase().contains("session") => self.oublier_session(),
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }

    pub async fn preparer(&self) -> Result<()> {
        let _v = self.verrou.lock().await;
        self.ouvrir_session().await.map(|_| ())
    }

    pub fn taille(&self) -> Option<(f64, f64)> {
        *self.taille.lock().unwrap()
    }

    pub async fn reglages_video(&self, ips: u32, qualite: u32, echelle: u32) -> Result<()> {
        self.session("POST", "/appium/settings", Some(&json!({"settings": {
            "mjpegServerFramerate": ips, "mjpegServerScreenshotQuality": qualite, "mjpegScalingFactor": echelle}})))
            .await
            .map(|_| ())
    }

    /// WDA coupe la correction automatique et la prédiction du clavier en démarrant (pour taper sans surprise) :
    /// réglages de l'iPhone remis comme iOS les livre. Rend ce que WDA avait laissé (correction, prédiction).
    pub async fn rendre_clavier(&self) -> Result<(Option<bool>, Option<bool>)> {
        let avant = self.session("GET", "/appium/settings", None).await?;
        let lire = |k: &str| avant["value"][k].as_bool();
        let etait = (lire("keyboardAutocorrection"), lire("keyboardPrediction"));
        if etait != (Some(true), Some(true)) {
            self.session("POST", "/appium/settings", Some(&json!({"settings": {"keyboardAutocorrection": true, "keyboardPrediction": true}})))
                .await?;
        }
        Ok(etait)
    }

    pub async fn nom(&self) -> String {
        match self.appel("GET", "/wda/device/info", None, Duration::from_secs(3)).await {
            Ok(v) => v["value"]["name"].as_str().unwrap_or("iPhone").to_owned(),
            Err(_) => "iPhone".into(),
        }
    }

    /// Capture PNG de l'écran
    pub async fn capture(&self) -> Result<Vec<u8>> {
        use base64::Engine;
        let v = self.appel("GET", "/screenshot", None, Duration::from_secs(30)).await?;
        Ok(base64::engine::general_purpose::STANDARD.decode(v["value"].as_str().unwrap_or(""))?)
    }

    /// Vrai si la capture est toute noire : écran éteint, donc verrouillé sur un iPhone à code (/wda/locked
    /// répond toujours faux sur iOS 27). L'écran verrouillé allumé montre au moins l'heure.
    pub async fn ecran_eteint(&self) -> bool {
        let Ok(png) = self.capture().await else { return false };
        match image::load_from_memory(&png) {
            Ok(i) => i.to_luma8().pixels().map(|p| p.0[0]).max().unwrap_or(0) < 12,
            Err(_) => false,
        }
    }

    /// Les touches 0 à 9 de l'écran du code, s'il est affiché : chiffre → (x, y) en fractions de l'écran.
    pub async fn touches_code(&self) -> Option<std::collections::HashMap<char, (f64, f64)>> {
        let rep = self.session("POST", "/elements", Some(&json!({"using": "class name", "value": "XCUIElementTypeKey"}))).await.ok()?;
        let ids: Vec<String> = rep["value"].as_array()?.iter().filter_map(|e| e["ELEMENT"].as_str().map(str::to_owned)).collect();
        let (l, h) = self.taille()?;
        if ids.len() < 10 {
            return None;
        }
        let mut touches = std::collections::HashMap::new();
        for i in ids {
            let nom = self.session("GET", &format!("/element/{i}/attribute/label"), None).await.ok()?;
            let nom = nom["value"].as_str().unwrap_or("");
            let mut c = nom.chars();
            if let (Some(ch), None) = (c.next(), c.next())
                && ch.is_ascii_digit()
            {
                let r = self.session("GET", &format!("/element/{i}/rect"), None).await.ok()?;
                let r = &r["value"];
                let x = (r["x"].as_f64()? + r["width"].as_f64()? / 2.0) / l;
                let y = (r["y"].as_f64()? + r["height"].as_f64()? / 2.0) / h;
                touches.insert(ch, (x, y));
            }
        }
        (touches.len() == 10).then_some(touches)
    }

    /// Geste par WDA (sans doigt HID) : chemin en points ; un seul point = toucher
    pub async fn geste(&self, chemin: &[(f64, f64)], duree_ms: u64) -> Result<()> {
        let (x0, y0) = chemin[0];
        let mut actions = vec![json!({"type": "pointerMove", "duration": 0, "x": x0, "y": y0}), json!({"type": "pointerDown", "button": 0})];
        if chemin.len() == 1 {
            actions.push(json!({"type": "pause", "duration": duree_ms}));
        } else {
            let pas = (duree_ms / (chemin.len() as u64 - 1)).max(10);
            for (x, y) in &chemin[1..] {
                actions.push(json!({"type": "pointerMove", "duration": pas, "x": x, "y": y}));
            }
        }
        actions.push(json!({"type": "pointerUp", "button": 0}));
        self.session("POST", "/actions", Some(&json!({"actions": [{"type": "pointer", "id": "doigt",
            "parameters": {"pointerType": "touch"}, "actions": actions}]})))
            .await
            .map(|_| ())
    }

    /// Texte tapé d'un bloc au clavier, là où est le curseur.
    pub async fn clavier(&self, texte: &str) -> Result<()> {
        self.session("POST", "/wda/keys", Some(&json!({"value": [texte], "frequency": 60}))).await.map(|_| ())
    }

    /// Le texte de l'alerte ouverte (app ou système), None s'il n'y en a pas.
    pub async fn texte_alerte(&self) -> Option<String> {
        tokio::time::timeout(Duration::from_secs(4), self.session("GET", "/alert/text", None)).await.ok()?.ok()?["value"].as_str().map(str::to_owned)
    }

    pub async fn taper(&self, texte: &str) -> Result<()> {
        self.session("POST", "/wda/keys", Some(&json!({"value": [texte]}))).await.map(|_| ())
    }

    pub async fn bouton(&self, nom: &str) -> Result<()> {
        match nom {
            "accueil" => {
                let _v = self.verrou.lock().await;
                self.appel("POST", "/wda/homescreen", None, Duration::from_secs(30)).await.map(|_| ())
            }
            "verrouiller" => self.session("POST", "/wda/lock", None).await.map(|_| ()),
            "deverrouiller" => self.session("POST", "/wda/unlock", None).await.map(|_| ()),
            "volumeUp" | "volumeDown" => self.session("POST", "/wda/pressButton", Some(&json!({"name": nom}))).await.map(|_| ()),
            "apps" => {
                let (l, h) = self.taille().ok_or_else(|| anyhow!("taille de l'écran inconnue"))?;
                self.geste(&[(l / 2.0, h - 2.0), (l / 2.0, h * 0.6), (l / 2.0, h * 0.6)], 900).await
            }
            _ => bail!("Bouton inconnu : {nom}"),
        }
    }

    /// L'arbre des éléments affichés (voir la session Python pour les mesures de profondeur)
    pub async fn arbre(&self, profondeur: u32) -> Result<Value> {
        self.session("POST", "/appium/settings", Some(&json!({"settings": {
            "snapshotMaxDepth": profondeur, "customSnapshotTimeout": 120, "waitForIdleTimeout": 0, "animationCoolOffTimeout": 0}})))
            .await?;
        Ok(self.session("GET", "/source?format=json&excluded_attributes=visible,accessible", None).await?["value"].clone())
    }

    /// Le fichier dans la pellicule, par PhotoKit (POST /wda/import-media du fork), avec le seul droit d'ajout.
    /// Un WDA d'origine répond 404.
    pub async fn importer_media(&self, chemin: &std::path::Path) -> Result<()> {
        use base64::Engine;
        let type_ = crate::photos::type_media(chemin).ok_or_else(|| anyhow!("{} : pas un média", chemin.display()))?;
        let donnees = base64::engine::general_purpose::STANDARD.encode(tokio::fs::read(chemin).await?);
        let nom = chemin.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        self.appel("POST", "/wda/import-media", Some(&json!({"name": nom, "mimeType": type_, "data": donnees})), Duration::from_secs(240))
            .await
            .map(|_| ())
    }

    pub async fn lancer_app(&self, bundle: &str) -> Result<()> {
        self.session("POST", "/wda/apps/launch", Some(&json!({"bundleId": bundle}))).await.map(|_| ())
    }

    /// Ferme la session WDA (sinon « Automation Running » reste affiché)
    pub async fn fermer_session(&self) {
        let sid = self.sid.lock().unwrap().take();
        if let Some(sid) = sid {
            let _ = self.appel("DELETE", &format!("/session/{sid}"), None, Duration::from_secs(5)).await;
        }
    }
}

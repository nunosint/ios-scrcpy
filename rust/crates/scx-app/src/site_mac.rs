//! Site du poste (ce Mac, ou un PC serveur d'iPhones) : l'app en version web, avec toutes les machines de l'app (pas une seule ferme comme le site d'un
//! serveur). Servi sur http://127.0.0.1:8790/app/ et publié par Tailscale Serve sur
//! https://<ce-mac>.<tailnet>.ts.net:9790/app/ (tailnet seulement). Le navigateur ne parle qu'au Mac : la liste des
//! machines (/api/flotte) et, pour chacune, son API relayée par la liaison de l'app (/api/m/<machine>/<route>), le
//! tunnel SSH et le jeton de chaque ferme restent sur le Mac. Connexion : mot de passe, clé d'accès, appareil de
//! confiance (acces_site.rs) ; le jeton de la ferme de ce Mac sert de premier accès et de secours.

use crate::{Etat, acces_site as acces, flotte_valeur, lire_jeton, tailscale_bin, toutes_machines};
use serde_json::json;
use std::time::Duration;
use tauri::Manager;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

pub const PORT: u16 = 8790;
pub const PORT_PUBLIC: u16 = 9790;

const INDEX: &str = include_str!("../ui/index.html");
const FICHIERS: &[(&str, &str, &str)] = &[
    ("app.js", "text/javascript", include_str!("../ui/app.js")),
    ("icones.js", "text/javascript", include_str!("../ui/icones.js")),
    ("style.css", "text/css", include_str!("../ui/style.css")),
    ("langue.js", "text/javascript", include_str!("../ui/langue.js")),
    ("langue-en.js", "text/javascript", include_str!("../ui/langue-en.js")),
    ("tutoriels.js", "text/javascript", include_str!("../ui/tutoriels.js")),
    ("web.js", "text/javascript", include_str!("../ui/web.js")),
];

/// index.html avec web.js chargé avant l'app, en mode « toutes les machines »
fn index() -> String {
    INDEX.replacen(
        "<script src=\"langue-en.js\">",
        &format!(
            "<script>window.scxSite = \"mac\"; window.scxPoste = \"{}\";</script>\n<script src=\"web.js\"></script>\n<script src=\"langue-en.js\">",
            std::env::consts::OS
        ),
        1,
    )
}

pub async fn servir(app: tauri::AppHandle) {
    let ecoute = match TcpListener::bind(("127.0.0.1", PORT)).await {
        Ok(e) => e,
        Err(_) => return, // une autre app ios-scrcpy le sert déjà
    };
    if publie() {
        tokio::spawn(publier());
    }
    loop {
        let Ok((flux, _)) = ecoute.accept().await else { continue };
        let app = app.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_secs(330), traiter(app, flux)).await;
        });
    }
}

/// Publié par un Mac, ou par un PC serveur d'iPhones (il reste allumé : la flotte s'ouvre sans le Mac). Un PC de plus,
/// lui, n'ouvre rien de lui-même sur le réseau.
fn publie() -> bool {
    #[cfg(windows)]
    return crate::poste::ferme::service();
    #[cfg(not(windows))]
    return cfg!(target_os = "macos");
}

/// https sur le tailnet (comme les sites des serveurs). Sans Tailscale : le site reste sur ce Mac seulement.
async fn publier() {
    let args = ["serve", "--bg", &format!("--https={PORT_PUBLIC}"), &format!("http://127.0.0.1:{PORT}")];
    let _ = tokio::time::timeout(Duration::from_secs(15), crate::poste::cmd(tailscale_bin()).args(args).output()).await;
}

/// Adresse du site sur le tailnet (https://<ce-mac>.<tailnet>.ts.net:9790/app/), si Tailscale tourne
pub async fn adresse() -> Option<String> {
    if !publie() {
        return None;
    }
    let o = tokio::time::timeout(Duration::from_secs(3), crate::poste::cmd(tailscale_bin()).args(["status", "--json"]).output())
        .await
        .ok()?
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).ok()?;
    let nom = v["Self"]["DNSName"].as_str()?.trim_end_matches('.');
    (!nom.is_empty()).then(|| format!("https://{nom}:{PORT_PUBLIC}/app/"))
}

struct Requete {
    methode: String,
    chemin: String,
    requete: Vec<(String, String)>,
    type_contenu: String,
    hote: String,
    agent: String,
    corps: Vec<u8>,
}

impl Requete {
    fn param(&self, k: &str) -> &str {
        self.requete.iter().find(|(c, _)| c == k).map(|(_, v)| v.as_str()).unwrap_or("")
    }
    fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.corps).unwrap_or_default()
    }
}

fn decoder(s: &str) -> String {
    let s = s.replace('+', " ");
    let o = s.as_bytes();
    let mut sortie = Vec::with_capacity(o.len());
    let mut i = 0;
    while i < o.len() {
        if o[i] == b'%' && i + 2 < o.len() {
            if let Some(b) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()) {
                sortie.push(b);
                i += 3;
                continue;
            }
        }
        sortie.push(o[i]);
        i += 1;
    }
    String::from_utf8_lossy(&sortie).into_owned()
}

fn encoder(s: &str) -> String {
    s.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

async fn lire(flux: &mut BufReader<TcpStream>) -> Option<Requete> {
    let mut ligne = String::new();
    flux.read_line(&mut ligne).await.ok()?;
    let mut morceaux = ligne.split_whitespace();
    let methode = morceaux.next()?.to_owned();
    let cible = morceaux.next()?.to_owned();
    let (mut longueur, mut type_contenu, mut hote, mut agent, mut transmis) = (0usize, String::new(), String::new(), String::new(), String::new());
    loop {
        let mut l = String::new();
        if flux.read_line(&mut l).await.ok()? == 0 {
            break;
        }
        let l = l.trim_end();
        if l.is_empty() {
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "content-length" => longueur = v.trim().parse().unwrap_or(0),
                "content-type" => type_contenu = v.trim().to_owned(),
                "host" => hote = v.trim().to_owned(),
                "x-forwarded-host" => transmis = v.trim().to_owned(),
                "user-agent" => agent = v.trim().to_owned(),
                _ => {}
            }
        }
    }
    if longueur > 8 << 20 {
        return None;
    }
    let mut corps = vec![0; longueur];
    flux.read_exact(&mut corps).await.ok()?;
    let (chemin, q) = cible.split_once('?').unwrap_or((&cible, ""));
    let requete = q.split('&').filter(|x| !x.is_empty()).map(|x| {
        let (k, v) = x.split_once('=').unwrap_or((x, ""));
        (decoder(k), decoder(v))
    });
    // derrière Tailscale Serve, l'adresse vue par le navigateur
    let hote = if transmis.is_empty() { hote } else { transmis };
    Some(Requete { methode, chemin: chemin.to_owned(), requete: requete.collect(), type_contenu, hote, agent, corps })
}

async fn repondre(flux: &mut BufReader<TcpStream>, code: &str, type_: &str, entetes: &str, corps: &[u8]) {
    let tete = format!(
        "HTTP/1.1 {code}\r\nContent-Type: {type_}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n{entetes}\r\n",
        corps.len()
    );
    let f = flux.get_mut();
    let _ = f.write_all(tete.as_bytes()).await;
    let _ = f.write_all(corps).await;
    let _ = f.shutdown().await;
}

async fn json_erreur(flux: &mut BufReader<TcpStream>, code: &str, texte: &str) {
    repondre(flux, code, "application/json", "", json!({ "erreur": texte }).to_string().as_bytes()).await;
}

async fn traiter(app: tauri::AppHandle, flux: TcpStream) {
    let mut flux = BufReader::new(flux);
    let Some(r) = lire(&mut flux).await else { return };
    // l'app (sans jeton : rien de secret dedans)
    if r.chemin == "/" || r.chemin == "/app" {
        return repondre(&mut flux, "301 Moved Permanently", "text/plain", "Location: /app/\r\n", b"").await;
    }
    if r.chemin == "/app/" || r.chemin == "/app/index.html" {
        return repondre(&mut flux, "200 OK", "text/html; charset=utf-8", "", index().as_bytes()).await;
    }
    if let Some(nom) = r.chemin.strip_prefix("/app/") {
        return match FICHIERS.iter().find(|f| f.0 == nom) {
            Some((_, t, c)) => repondre(&mut flux, "200 OK", &format!("{t}; charset=utf-8"), "", c.as_bytes()).await,
            None => repondre(&mut flux, "404 Not Found", "text/plain", "", b"introuvable").await,
        };
    }
    let machines = toutes_machines();
    let jeton_ferme = lire_jeton(&machines[0]).await.unwrap_or_default();
    let ok = |v: serde_json::Value| v.to_string().into_bytes();
    let code = |c: u16| match c { 400 => "400 Bad Request", 429 => "429 Too Many Requests", 500 => "500 Internal Server Error", _ => "403 Forbidden" };
    // connexion : sans jeton
    match (r.methode.as_str(), r.chemin.as_str()) {
        (_, "/api/connexion") => return repondre(&mut flux, "200 OK", "application/json", "", &ok(acces::resume())).await,
        ("POST", "/api/connexion/mdp") => {
            let c = r.json();
            let res = acces::connexion_mdp(c["mdp"].as_str().unwrap_or(""), c["confiance"] == true, &r.agent, &jeton_ferme);
            return match res {
                Ok(v) => repondre(&mut flux, "200 OK", "application/json", "", &ok(v)).await,
                Err((c, e)) => json_erreur(&mut flux, code(c), &e).await,
            };
        }
        ("POST", "/api/connexion/cle") => return repondre(&mut flux, "200 OK", "application/json", "", &ok(acces::debut_connexion(&r.hote))).await,
        ("POST", "/api/connexion/cle/fin") => {
            let c = r.json();
            return match acces::fin_connexion(&r.hote, &c, &r.agent, c["confiance"] == true) {
                Ok(v) => repondre(&mut flux, "200 OK", "application/json", "", &ok(v)).await,
                Err((c, e)) => json_erreur(&mut flux, code(c), &e).await,
            };
        }
        _ => {}
    }
    // le reste : un appareil connecté (ou le jeton de la ferme de ce Mac)
    let Some(appareil) = acces::verifier(r.param("jeton"), &jeton_ferme) else {
        return json_erreur(&mut flux, "403 Forbidden", "connexion expirée").await;
    };
    match (r.methode.as_str(), r.chemin.as_str()) {
        (_, "/api/securite") => return repondre(&mut flux, "200 OK", "application/json", "", &ok(acces::securite(&appareil))).await,
        ("POST", "/api/securite/mdp") => {
            return match acces::definir_mdp(r.json()["mdp"].as_str().unwrap_or("")) {
                Ok(()) => repondre(&mut flux, "200 OK", "application/json", "", b"{}").await,
                Err(e) => json_erreur(&mut flux, "400 Bad Request", &e).await,
            };
        }
        ("POST", "/api/securite/cle") => return repondre(&mut flux, "200 OK", "application/json", "", &ok(acces::debut_inscription(&r.hote))).await,
        ("POST", "/api/securite/cle/fin") => {
            let mut c = r.json();
            if c["nom"].as_str().unwrap_or("").is_empty() {
                c["nom"] = json!(acces::nom_appareil(&r.agent));
            }
            return match acces::fin_inscription(&r.hote, &c) {
                Ok(()) => repondre(&mut flux, "200 OK", "application/json", "", b"{}").await,
                Err(e) => json_erreur(&mut flux, "400 Bad Request", &e).await,
            };
        }
        ("POST", "/api/securite/retirer") => {
            let c = r.json();
            acces::retirer(c["appareil"].as_str(), c["cle"].as_str());
            return repondre(&mut flux, "200 OK", "application/json", "", b"{}").await;
        }
        ("POST", "/api/deconnexion") => {
            acces::deconnecter(&appareil);
            return repondre(&mut flux, "200 OK", "application/json", "", b"{}").await;
        }
        _ => {}
    }
    let etat = app.state::<Etat>();
    if r.chemin == "/api/flotte" {
        let v = flotte_valeur(&app).await;
        return repondre(&mut flux, "200 OK", "application/json", "", v.to_string().as_bytes()).await;
    }
    if r.chemin == "/api/adresse" {
        return repondre(&mut flux, "200 OK", "application/json", "", json!({ "adresse": adresse().await }).to_string().as_bytes()).await;
    }
    // /api/m/<machine>/<route> : relayé à la ferme de la machine, avec son jeton
    let Some(reste) = r.chemin.strip_prefix("/api/m/") else {
        return json_erreur(&mut flux, "404 Not Found", "inconnu").await;
    };
    let Some((nom, route)) = reste.split_once('/') else {
        return json_erreur(&mut flux, "404 Not Found", "inconnu").await;
    };
    let nom = decoder(nom);
    let Some(m) = machines.iter().find(|m| m.nom == nom) else {
        return json_erreur(&mut flux, "404 Not Found", &format!("machine inconnue : {nom}")).await;
    };
    if route.is_empty() || route.contains("..") {
        return json_erreur(&mut flux, "404 Not Found", "inconnu").await;
    }
    let l = match etat.liaison(m).await {
        Ok(l) => l,
        Err(e) => return json_erreur(&mut flux, "502 Bad Gateway", &e).await,
    };
    let q: Vec<String> = r
        .requete
        .iter()
        .filter(|(k, _)| k != "jeton")
        .map(|(k, v)| format!("{}={}", encoder(k), encoder(v)))
        .chain(std::iter::once(format!("jeton={}", encoder(&l.jeton))))
        .collect();
    let url = format!("http://127.0.0.1:{}/api/{route}?{}", l.port, q.join("&"));
    let methode = if r.methode == "POST" { reqwest::Method::POST } else { reqwest::Method::GET };
    let delai = if route == "preparer" { 320 } else { 100 };
    let mut envoi = etat.http.request(methode.clone(), url).timeout(Duration::from_secs(delai));
    if methode == reqwest::Method::POST {
        envoi = envoi
            .header("Content-Type", if r.type_contenu.is_empty() { "application/json" } else { &r.type_contenu })
            .body(r.corps);
    }
    match envoi.send().await {
        Ok(rep) => {
            let code = rep.status();
            let type_ = rep.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_owned();
            let corps = rep.bytes().await.unwrap_or_default();
            let ligne = format!("{} {}", code.as_u16(), code.canonical_reason().unwrap_or(""));
            repondre(&mut flux, &ligne, &type_, "", &corps).await;
        }
        Err(e) => {
            etat.liaisons.lock().await.remove(&m.nom); // tunnel tombé : refait au prochain appel
            json_erreur(&mut flux, "502 Bad Gateway", &format!("{} ne répond pas : {e}", m.nom)).await;
        }
    }
}

#[cfg(test)]
mod essais {
    #[test]
    fn index_charge_web_js_en_mode_mac() {
        let i = super::index();
        assert!(i.contains("window.scxSite = \"mac\""));
        assert!(i.find("web.js").unwrap() < i.find("langue-en.js").unwrap());
    }
    #[test]
    fn decoder_encoder() {
        assert_eq!(super::decoder("iPhone%20EA201E"), "iPhone EA201E");
        assert_eq!(super::decoder("a+b%2Fc"), "a b/c");
        assert_eq!(super::decoder("100%"), "100%");
        assert_eq!(super::encoder("Ce Mac/é"), "Ce%20Mac%2F%C3%A9");
    }
}

//! La seule porte de sortie du tunnel : une connexion au proxy HTTP, puis CONNECT. Il n'existe aucune autre fonction
//! qui ouvre une connexion vers l'extérieur dans cette bibliothèque : un échec ici est un échec pour l'app.

use base64::Engine;
use serde_json::Value;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const ATTENTE: Duration = Duration::from_secs(12);
const REPONSE_MAX: usize = 8192;

#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    pub hote: String,
    pub port: u16,
    pub utilisateur: String,
    pub mdp: String,
    /// Adresses de l'hôte déjà connues (données par la ferme) : essayées sans résoudre le nom.
    pub adresses: Vec<IpAddr>,
}

/// Le mot de passe ne sort dans aucun journal.
impl std::fmt::Debug for Proxy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.hote, self.port)
    }
}

impl Proxy {
    pub fn de_json(v: &Value) -> Option<Proxy> {
        let texte = |c: &str| v[c].as_str().unwrap_or_default().trim().to_owned();
        let hote = texte("hote");
        let propre = |s: &str| !s.chars().any(char::is_control);
        let p = Proxy {
            port: u16::try_from(v["port"].as_u64()?).ok().filter(|p| *p != 0)?,
            utilisateur: texte("utilisateur"),
            mdp: v["mdp"].as_str().unwrap_or_default().to_owned(),
            adresses: v["adresses"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()?.parse().ok()).collect()).unwrap_or_default(),
            hote,
        };
        let bon = !p.hote.is_empty() && !p.hote.contains(['/', '@', ' ']) && !p.utilisateur.contains(':');
        (bon && propre(&p.hote) && propre(&p.utilisateur) && propre(&p.mdp)).then_some(p)
    }

    async fn adresses(&self) -> Vec<SocketAddr> {
        if let Ok(ip) = self.hote.parse::<IpAddr>() {
            return vec![(ip, self.port).into()];
        }
        let mut l: Vec<SocketAddr> = self.adresses.iter().map(|ip| (*ip, self.port).into()).collect();
        if l.is_empty()
            && let Ok(Ok(r)) = tokio::time::timeout(ATTENTE, tokio::net::lookup_host((self.hote.as_str(), self.port))).await
        {
            // une adresse inventée par notre propre DNS ramènerait la connexion dans le tunnel
            l.extend(r.filter(|a| !matches!(a.ip(), IpAddr::V4(v) if crate::noms::inventee(v))));
        }
        l
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Echec {
    /// Le proxy ne répond pas
    Injoignable(String),
    /// 407 : identifiant ou mot de passe refusé
    Refuse,
    /// Le proxy va bien, mais ne joint pas cette destination
    Destination(u16),
}

impl std::fmt::Display for Echec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Echec::Injoignable(e) => write!(f, "proxy injoignable : {e}"),
            Echec::Refuse => write!(f, "proxy : identifiant ou mot de passe refusé"),
            Echec::Destination(c) => write!(f, "le proxy n'a pas joint la destination ({c})"),
        }
    }
}

/// Ouvre `cible` (« nom:port ») à travers le proxy. Rend la connexion et les octets déjà reçus après la réponse.
pub async fn ouvrir(proxy: &Proxy, cible: &str) -> Result<(TcpStream, Vec<u8>), Echec> {
    match tokio::time::timeout(ATTENTE * 2, ouvrir_sans_limite(proxy, cible)).await {
        Ok(r) => r,
        Err(_) => Err(Echec::Injoignable("pas de réponse".into())),
    }
}

async fn ouvrir_sans_limite(proxy: &Proxy, cible: &str) -> Result<(TcpStream, Vec<u8>), Echec> {
    let mut souci = "nom introuvable".to_owned();
    let mut prise = None;
    for a in proxy.adresses().await {
        match tokio::time::timeout(ATTENTE, TcpStream::connect(a)).await {
            Ok(Ok(s)) => {
                prise = Some(s);
                break;
            }
            Ok(Err(e)) => souci = e.kind().to_string(),
            Err(_) => souci = "pas de réponse".into(),
        }
    }
    let mut s = prise.ok_or(Echec::Injoignable(souci))?;
    let _ = s.set_nodelay(true);
    let coupe = |e: std::io::Error| Echec::Injoignable(e.kind().to_string());
    let mut demande = format!("CONNECT {cible} HTTP/1.1\r\nHost: {cible}\r\nProxy-Connection: Keep-Alive\r\n");
    if !proxy.utilisateur.is_empty() {
        let acces = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", proxy.utilisateur, proxy.mdp));
        demande.push_str(&format!("Proxy-Authorization: Basic {acces}\r\n"));
    }
    demande.push_str("\r\n");
    s.write_all(demande.as_bytes()).await.map_err(coupe)?;
    let mut recu = Vec::with_capacity(512);
    let fin = loop {
        if let Some(i) = recu.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        if recu.len() > REPONSE_MAX {
            return Err(Echec::Injoignable("réponse illisible".into()));
        }
        if s.read_buf(&mut recu).await.map_err(coupe)? == 0 {
            return Err(Echec::Injoignable("connexion fermée par le proxy".into()));
        }
    };
    match code(&recu) {
        Some(200..=299) => Ok((s, recu.split_off(fin))),
        Some(407) => Err(Echec::Refuse),
        Some(c) => Err(Echec::Destination(c)),
        None => Err(Echec::Injoignable("ce n'est pas un proxy HTTP".into())),
    }
}

fn code(reponse: &[u8]) -> Option<u16> {
    let ligne = std::str::from_utf8(reponse.split(|o| *o == b'\r').next()?).ok()?;
    let mut mots = ligne.split(' ');
    mots.next().filter(|m| m.starts_with("HTTP/1."))?;
    mots.next()?.parse().ok()
}

#[cfg(test)]
mod essais {
    use super::*;
    use serde_json::json;

    #[test]
    fn lecture_du_proxy() {
        let p = Proxy::de_json(&json!({"hote": " 203.0.113.9 ", "port": 8080, "utilisateur": "u", "mdp": "m:dp", "adresses": ["203.0.113.9", "x"]})).unwrap();
        assert_eq!((p.hote.as_str(), p.port, p.adresses.len()), ("203.0.113.9", 8080, 1));
        assert!(!format!("{p:?}").contains("m:dp"), "mot de passe absent des journaux");
        for faux in [
            json!(null), json!({"hote": "", "port": 1}), json!({"hote": "h", "port": 0}), json!({"hote": "h", "port": 70000}),
            json!({"hote": "http://h", "port": 1}), json!({"hote": "h", "port": 1, "utilisateur": "a:b"}),
            json!({"hote": "h", "port": 1, "utilisateur": "a\r\nX: y"}), json!({"hote": "h\nx", "port": 1}),
        ] {
            assert!(Proxy::de_json(&faux).is_none(), "{faux}");
        }
    }

    #[test]
    fn code_de_la_reponse() {
        assert_eq!(code(b"HTTP/1.1 200 Connection established\r\n\r\n"), Some(200));
        assert_eq!(code(b"HTTP/1.0 407 x\r\n\r\n"), Some(407));
        assert_eq!(code(b"SSH-2.0-x\r\n\r\n"), None);
        assert_eq!(code(b"\xff\xfe\r\n\r\n"), None);
    }
}

//! Proxy 4G, côté ferme : un port par iPhone, en SOCKS5 et en HTTP (CONNECT et http://), avec mot de passe. Chaque
//! connexion part par le câble (usbmux) vers le petit serveur SOCKS5 de l'app de l'iPhone (crates/scx-iphone,
//! relais.rs), qui sort par la puce cellulaire et jamais par le Wi-Fi. Ni WDA ni session nécessaires : si l'app est
//! fermée, elle est rouverte en arrière-plan.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use idevice::IdeviceSocket;
use crate::Iphone;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Port du relais dans l'iPhone (scx-iphone : relais::PORT).
pub const PORT_IPHONE: u16 = 9200;
/// Entre deux réveils de l'app (elle peut être en train de redémarrer avec WDA).
const REVEIL: Duration = Duration::from_secs(20);
const TETE_MAX: usize = 64 * 1024;

#[derive(Default, Debug)]
pub struct Compteurs {
    /// octets envoyés par la 4G, et reçus
    pub envoyes: AtomicU64,
    pub recus: AtomicU64,
    pub ouvertes: AtomicU64,
    pub total: AtomicU64,
    /// la dernière connexion refusée, et pourquoi
    pub erreur: std::sync::Mutex<String>,
}

#[derive(Clone, Debug)]
pub struct Acces {
    pub utilisateur: String,
    pub mdp: String,
}

impl Acces {
    /// Comparaison qui ne s'arrête pas au premier octet faux.
    fn vaut(&self, u: &[u8], m: &[u8]) -> bool {
        let egal = |a: &[u8], b: &[u8]| a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0;
        egal(self.utilisateur.as_bytes(), u) & egal(self.mdp.as_bytes(), m)
    }
}

/// L'iPhone derrière un proxy, et le dernier réveil de son app.
pub struct Relais {
    udid: String,
    /// L'iPhone tel que vu au dernier branchement : relu quand il ne répond plus (usbmuxd change son numéro)
    iphone: tokio::sync::Mutex<Option<Iphone>>,
    reveil: tokio::sync::Mutex<Option<Instant>>,
}

impl Relais {
    pub fn nouveau(udid: impl Into<String>) -> Self {
        Self { udid: udid.into(), iphone: Default::default(), reveil: Default::default() }
    }

    async fn iphone(&self) -> Result<Iphone> {
        let mut i = self.iphone.lock().await;
        if i.is_none() {
            *i = crate::lister().await?.into_iter().find(|i| i.udid == self.udid);
        }
        i.clone().ok_or_else(|| anyhow!("iPhone débranché"))
    }

    async fn essai(&self) -> Result<IdeviceSocket> {
        let r = self.iphone().await?.provider().connect(PORT_IPHONE).await;
        if r.is_err() {
            *self.iphone.lock().await = None;
        }
        r?.get_socket().ok_or_else(|| anyhow!("connexion sans socket"))
    }

    /// L'adresse IP vue de l'extérieur, lue par la 4G (api.ipify.org la renvoie à qui la demande).
    pub async fn ip_sortie(&self) -> Result<String> {
        const SITE: &str = "api.ipify.org";
        let (mut tel, r) = joindre(self, &demande(SITE, 80)?).await?;
        match r[1] {
            0 => {}
            3 => bail!("pas de réseau cellulaire sur l'iPhone"),
            _ => bail!("internet injoignable par la 4G"),
        }
        tel.write_all(format!("GET / HTTP/1.1\r\nHost: {SITE}\r\nConnection: close\r\n\r\n").as_bytes()).await?;
        tel.flush().await?;
        let mut t = Vec::new();
        tokio::time::timeout(Duration::from_secs(12), tel.take(8192).read_to_end(&mut t)).await.map_err(|_| anyhow!("la 4G ne répond pas"))??;
        ip_de(&t).ok_or_else(|| anyhow!("adresse IP non reçue"))
    }

    /// Une connexion au relais de l'app ; l'app est rouverte si elle ne répond pas.
    async fn connecter(&self) -> Result<IdeviceSocket> {
        for i in 0..3 {
            match self.essai().await {
                Ok(s) => return Ok(s),
                Err(_) if i < 2 => tokio::time::sleep(Duration::from_millis(400)).await,
                Err(_) => {}
            }
        }
        let iphone = self.iphone().await?;
        let mut r = self.reveil.lock().await;
        if r.is_none_or(|t| t.elapsed() > REVEIL) {
            let mut apps = iphone.runners_wda().await.unwrap_or_default();
            apps.sort_by_key(|a| a != crate::APP_IPHONE);
            let app = apps.into_iter().next().ok_or_else(|| anyhow!("l'app ios-scrcpy n'est pas installée sur l'iPhone"))?;
            // ouverte mais endormie ou bloquée : relancée, sauf si c'est WDA qui la tient
            for relancer in [false, true] {
                if relancer && iphone.wda_vivant().await {
                    break;
                }
                iphone.ouvrir_app_mere(&app, relancer).await?;
                for _ in 0..10 {
                    if let Ok(s) = self.essai().await {
                        return Ok(s);
                    }
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
            *r = Some(Instant::now());
        }
        bail!("l'app ios-scrcpy de l'iPhone ne répond pas (trop ancienne : mets-la à jour)")
    }
}

/// Sert le proxy de cet iPhone jusqu'à l'abandon de la tâche.
pub async fn servir(ecoute: TcpListener, iphone: Arc<Relais>, acces: Option<Acces>, compteurs: Arc<Compteurs>) {
    let acces = Arc::new(acces);
    let mut taches = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            r = ecoute.accept() => {
                let Ok((client, _)) = r else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
                let (iphone, acces, compteurs) = (iphone.clone(), acces.clone(), compteurs.clone());
                taches.spawn(async move {
                    compteurs.total.fetch_add(1, Ordering::Relaxed);
                    compteurs.ouvertes.fetch_add(1, Ordering::Relaxed);
                    if let Err(e) = traiter(client, &iphone, acces.as_ref().as_ref(), &compteurs).await {
                        *compteurs.erreur.lock().unwrap() = format!("{e:#}");
                    }
                    compteurs.ouvertes.fetch_sub(1, Ordering::Relaxed);
                });
            }
            Some(_) = taches.join_next() => {}
        }
    }
}

async fn traiter(mut client: TcpStream, iphone: &Relais, acces: Option<&Acces>, compteurs: &Compteurs) -> Result<()> {
    client.set_nodelay(true)?;
    let mut premier = [0u8; 1];
    let delai = Duration::from_secs(20);
    tokio::time::timeout(delai, client.read_exact(&mut premier)).await??;
    if premier[0] == 5 {
        let demande = tokio::time::timeout(delai, entree_socks(&mut client, acces)).await??;
        match joindre(iphone, &demande).await {
            Ok((tel, reponse)) => {
                client.write_all(&reponse).await?;
                if reponse[1] == 0 { relayer(client, tel, compteurs).await } else { Ok(()) }
            }
            Err(e) => {
                client.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
                Err(e)
            }
        }
    } else {
        http(client, premier[0], iphone, acces, compteurs).await
    }
}

/// La première ligne du corps qui est une adresse IP.
fn ip_de(reponse: &[u8]) -> Option<String> {
    let t = String::from_utf8_lossy(reponse);
    let (_, corps) = t.split_once("\r\n\r\n")?;
    corps.lines().map(str::trim).find(|l| l.parse::<std::net::IpAddr>().is_ok()).map(str::to_owned)
}

/// SOCKS5 côté client (le 5 de tête déjà lu) : accès vérifié, puis la demande telle quelle, à transmettre.
async fn entree_socks(c: &mut (impl AsyncRead + AsyncWrite + Unpin), acces: Option<&Acces>) -> Result<Vec<u8>> {
    let n = c.read_u8().await?;
    let mut methodes = vec![0u8; n as usize];
    c.read_exact(&mut methodes).await?;
    let voulue = if acces.is_some() { 2 } else { 0 };
    if !methodes.contains(&voulue) {
        c.write_all(&[5, 0xff]).await?;
        bail!("le client ne propose pas la bonne méthode d'accès");
    }
    c.write_all(&[5, voulue]).await?;
    if let Some(a) = acces {
        let _version = c.read_u8().await?;
        let mut u = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut u).await?;
        let mut m = vec![0u8; c.read_u8().await? as usize];
        c.read_exact(&mut m).await?;
        let bon = a.vaut(&u, &m);
        c.write_all(&[1, u8::from(!bon)]).await?;
        if !bon {
            bail!("mot de passe refusé");
        }
    }
    let mut d = vec![0u8; 4];
    c.read_exact(&mut d).await?;
    let reste = match d[3] {
        1 => 4,
        4 => 16,
        3 => {
            let n = c.read_u8().await?;
            d.push(n);
            n as usize
        }
        _ => bail!("type d'adresse SOCKS5 inconnu"),
    };
    let debut = d.len();
    d.resize(debut + reste + 2, 0);
    c.read_exact(&mut d[debut..]).await?;
    Ok(d)
}

/// La demande SOCKS5 pour « hôte:port ».
fn demande(hote: &str, port: u16) -> Result<Vec<u8>> {
    if hote.is_empty() || hote.len() > 255 {
        bail!("nom d'hôte invalide");
    }
    let mut d = vec![5, 1, 0, 3, hote.len() as u8];
    d.extend(hote.as_bytes());
    d.extend(port.to_be_bytes());
    Ok(d)
}

/// Ouvre le relais de l'iPhone et lui passe la demande : (connexion, réponse SOCKS5).
async fn joindre(iphone: &Relais, demande: &[u8]) -> Result<(IdeviceSocket, Vec<u8>)> {
    let travail = async {
        let mut s = iphone.connecter().await?;
        s.write_all(&[5, 1, 0]).await?;
        s.flush().await?;
        let mut t = [0u8; 2];
        s.read_exact(&mut t).await?;
        if t != [5, 0] {
            bail!("réponse inattendue du relais de l'iPhone");
        }
        s.write_all(demande).await?;
        s.flush().await?;
        let mut r = vec![0u8; 10];
        s.read_exact(&mut r).await?;
        Ok((s, r))
    };
    tokio::time::timeout(Duration::from_secs(50), travail).await.map_err(|_| anyhow!("l'iPhone ne répond pas"))?
}

#[derive(Debug, PartialEq, Eq)]
struct Requete {
    hote: String,
    port: u16,
    /// Some : requête http:// réécrite, à envoyer au serveur ; None : CONNECT
    a_envoyer: Option<Vec<u8>>,
    acces: Option<(Vec<u8>, Vec<u8>)>,
}

/// « hote:port », « [v6]:port » ou « hote ».
fn hote_port(a: &str, defaut: u16) -> Option<(String, u16)> {
    if let Some(r) = a.strip_prefix('[') {
        let (h, p) = r.split_once(']')?;
        return Some((h.into(), p.strip_prefix(':').map_or(Some(defaut), |p| p.parse().ok())?));
    }
    match a.rsplit_once(':') {
        Some((h, p)) => Some((h.into(), p.parse().ok()?)),
        None => Some((a.into(), defaut)),
    }
}

/// Lit l'en-tête (jusqu'à la ligne vide comprise).
fn lire_tete(tete: &[u8]) -> Option<Requete> {
    let t = std::str::from_utf8(tete).ok()?;
    let mut lignes = t.trim_end_matches("\r\n").split("\r\n");
    let mut l = lignes.next()?.split(' ');
    let (methode, cible, version) = (l.next()?, l.next()?, l.next()?);
    let entetes: Vec<&str> = lignes.collect();
    let valeur = |nom: &str| entetes.iter().find_map(|e| e.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(nom)).map(|(_, v)| v.trim()));
    let acces = valeur("proxy-authorization")
        .and_then(|v| v.split_once(' ').filter(|(t, _)| t.eq_ignore_ascii_case("basic")))
        .and_then(|(_, b)| base64::engine::general_purpose::STANDARD.decode(b.trim()).ok())
        .and_then(|d| d.iter().position(|o| *o == b':').map(|i| (d[..i].to_vec(), d[i + 1..].to_vec())));
    if methode.eq_ignore_ascii_case("CONNECT") {
        let (hote, port) = hote_port(cible, 443)?;
        return Some(Requete { hote, port, a_envoyer: None, acces });
    }
    let reste = cible.get(..7).filter(|p| p.eq_ignore_ascii_case("http://")).map(|_| &cible[7..])?;
    let i = reste.find(['/', '?']).unwrap_or(reste.len());
    let (lieu, chemin) = reste.split_at(i);
    let (hote, port) = hote_port(lieu.rsplit('@').next()?, 80)?;
    let mut r = format!("{methode} {}{chemin} {version}\r\n", if chemin.starts_with('/') { "" } else { "/" });
    // une requête par connexion : la suivante peut viser un autre hôte
    for e in &entetes {
        let nom = e.split(':').next().unwrap_or("").to_ascii_lowercase();
        if !nom.starts_with("proxy-") && nom != "connection" && nom != "keep-alive" {
            r += e;
            r += "\r\n";
        }
    }
    r += "Connection: close\r\n\r\n";
    Some(Requete { hote, port, a_envoyer: Some(r.into_bytes()), acces })
}

async fn http(mut client: TcpStream, premier: u8, iphone: &Relais, acces: Option<&Acces>, compteurs: &Compteurs) -> Result<()> {
    let mut lu = vec![premier];
    let lecture = async {
        loop {
            if let Some(i) = lu.windows(4).position(|w| w == b"\r\n\r\n") {
                return Ok(i + 4);
            }
            if lu.len() > TETE_MAX || client.read_buf(&mut lu).await? == 0 {
                bail!("en-tête HTTP incomplet");
            }
        }
    };
    let fin = tokio::time::timeout(Duration::from_secs(20), lecture).await??;
    let suite = lu.split_off(fin);
    let Some(r) = lire_tete(&lu) else {
        client.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
        bail!("requête de proxy illisible");
    };
    if let Some(a) = acces
        && !r.acces.as_ref().is_some_and(|(u, m)| a.vaut(u, m))
    {
        client
            .write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"ios-scrcpy\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
        bail!("mot de passe refusé");
    }
    let ouvert = match joindre(iphone, &demande(&r.hote, r.port)?).await {
        Ok((tel, rep)) if rep[1] == 0 => Ok(tel),
        Ok((_, rep)) if rep[1] == 3 => Err(anyhow!("pas de reseau cellulaire sur l'iPhone")),
        Ok(_) => Err(anyhow!("hote injoignable par la 4G")),
        Err(e) => Err(e),
    };
    let mut tel = match ouvert {
        Ok(t) => t,
        Err(e) => {
            let m = format!("{e:#}\n");
            let t = format!("HTTP/1.1 502 Bad Gateway\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{m}", m.len());
            client.write_all(t.as_bytes()).await?;
            return Err(e);
        }
    };
    match &r.a_envoyer {
        None => client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await?,
        Some(t) => {
            tel.write_all(t).await?;
            compteurs.envoyes.fetch_add(t.len() as u64, Ordering::Relaxed);
        }
    }
    tel.write_all(&suite).await?;
    tel.flush().await?;
    compteurs.envoyes.fetch_add(suite.len() as u64, Ordering::Relaxed);
    relayer(client, tel, compteurs).await
}

async fn copier(mut de: impl AsyncRead + Unpin, mut vers: impl AsyncWrite + Unpin, compte: &AtomicU64) -> std::io::Result<()> {
    let mut t = vec![0u8; 64 * 1024];
    loop {
        let n = de.read(&mut t).await?;
        if n == 0 {
            return vers.shutdown().await;
        }
        vers.write_all(&t[..n]).await?;
        vers.flush().await?;
        compte.fetch_add(n as u64, Ordering::Relaxed);
    }
}

async fn relayer(client: TcpStream, tel: IdeviceSocket, compteurs: &Compteurs) -> Result<()> {
    let (cl, ce) = client.into_split();
    let (tl, te) = tokio::io::split(tel);
    tokio::try_join!(copier(cl, te, &compteurs.envoyes), copier(tl, ce, &compteurs.recus))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requetes_http() {
        let r = lire_tete(b"CONNECT exemple.fr:8443 HTTP/1.1\r\nHost: exemple.fr\r\nProxy-Authorization: Basic dTptOng=\r\n\r\n").unwrap();
        assert_eq!((r.hote.as_str(), r.port, &r.a_envoyer), ("exemple.fr", 8443, &None));
        assert_eq!(r.acces, Some((b"u".to_vec(), b"m:x".to_vec())), "le mot de passe peut contenir « : »");
        let r = lire_tete(b"GET http://exemple.fr/a?b=1 HTTP/1.1\r\nHost: exemple.fr\r\nProxy-Authorization: Basic eA==\r\nProxy-Connection: keep-alive\r\nAccept: */*\r\n\r\n").unwrap();
        assert_eq!((r.hote.as_str(), r.port), ("exemple.fr", 80));
        assert_eq!(r.a_envoyer.unwrap(), b"GET /a?b=1 HTTP/1.1\r\nHost: exemple.fr\r\nAccept: */*\r\nConnection: close\r\n\r\n");
        let r = lire_tete(b"GET http://[::2]:81 HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!((r.hote.as_str(), r.port), ("::2", 81));
        assert!(r.a_envoyer.unwrap().starts_with(b"GET / HTTP/1.1\r\n"));
        assert!(lire_tete(b"GET /flotte HTTP/1.1\r\nHost: x\r\n\r\n").is_none(), "pas une requête de proxy");
    }

    #[test]
    fn adresse_de_sortie() {
        assert_eq!(ip_de(b"HTTP/1.1 200 OK\r\nX: 1.2.3.4\r\n\r\n37.167.188.16").as_deref(), Some("37.167.188.16"));
        assert_eq!(ip_de(b"HTTP/1.1 301 Moved\r\nX: 1.2.3.4\r\n\r\n<html>"), None);
    }

    #[tokio::test]
    async fn socks_avec_mot_de_passe() {
        let acces = Acces { utilisateur: "u".into(), mdp: "secret".into() };
        for (mdp, bon) in [("secret", true), ("secre", false), ("secreT", false)] {
            let (mut client, mut serveur) = tokio::io::duplex(1024);
            let mut o = vec![2, 0, 2, 1, 1, b'u', mdp.len() as u8];
            o.extend(mdp.as_bytes());
            let suite = demande("a.fr", 443).unwrap();
            o.extend(&suite);
            client.write_all(&o).await.unwrap();
            let r = entree_socks(&mut serveur, Some(&acces)).await;
            assert_eq!(r.ok(), bon.then_some(suite), "{mdp}");
            let mut dit = [0u8; 4];
            client.read_exact(&mut dit).await.unwrap();
            assert_eq!(dit, [5, 2, 1, u8::from(!bon)]);
        }
        let (mut client, mut serveur) = tokio::io::duplex(64);
        client.write_all(&[1, 0]).await.unwrap();
        assert!(entree_socks(&mut serveur, Some(&acces)).await.is_err(), "sans mot de passe : refusé");
    }
}

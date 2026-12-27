//! Le tunnel : paquets de l'iPhone → tri → pile TCP → proxy. Sans proxy réglé, tout est refusé.

use crate::mandataire::{self, Echec, Proxy};
use crate::noms::{self, Noms};
use crate::paquets::{self, Tri};
use ipstack::{IpStack, IpStackConfig, IpStackStream, IpStackTcpStream, TcpConfig, TcpOptions};
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, watch};

pub const MTU: u16 = 1400;
/// La ferme le joint par le câble (usbmux) ; il n'écoute que sur la boucle locale de l'iPhone.
pub const PORT_COMMANDES: u16 = 18427;
const PAQUETS_EN_ATTENTE: usize = 1024;
/// L'extension n'a droit qu'à une cinquantaine de Mo.
const CONNEXIONS_MAX: usize = 400;
/// Une connexion sans un octet pendant ce temps est fermée (les notifications d'Apple restent muettes longtemps).
const INACTIVITE: Duration = Duration::from_secs(1800);

pub type Sortie = Arc<dyn Fn(&[u8]) + Send + Sync>;
/// Garde le nouveau proxy (trousseau de l'iPhone). Vrai s'il est gardé.
pub type Garder = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Default)]
struct Compteurs {
    envoyes: AtomicU64,
    recus: AtomicU64,
    ouvertes: AtomicUsize,
    total: AtomicU64,
    refusees: AtomicU64,
    dns: AtomicU64,
    udp_refuses: AtomicU64,
}

#[derive(Default)]
struct Sante {
    dernier_succes: Option<u64>,
    dernier_echec: Option<u64>,
    souci: Option<String>,
    ip: Option<String>,
    ip_vue: Option<u64>,
}

struct Interieur {
    proxy: RwLock<Option<Proxy>>,
    jeton: RwLock<String>,
    noms: Mutex<Noms>,
    sante: Mutex<Sante>,
    compteurs: Compteurs,
    /// Change à chaque nouveau proxy ou changement de réseau : les connexions en cours se ferment.
    generation: watch::Sender<u64>,
    /// Ni Wi-Fi ni 4G : dit, jamais utilisé pour bloquer (iOS peut se tromper un instant)
    sans_reseau: AtomicBool,
    sortie: Sortie,
    garder: Garder,
    debut: Instant,
}

pub struct Moteur {
    interieur: Arc<Interieur>,
    entree: mpsc::Sender<Vec<u8>>,
    taches: Vec<tokio::task::JoinHandle<()>>,
}

fn maintenant() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Les paquets TCP pour la pile, un par lecture ; ce qu'elle écrit retourne à l'iPhone.
struct Appareil {
    paquets: mpsc::Receiver<Vec<u8>>,
    sortie: Sortie,
}

impl AsyncRead for Appareil {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, tampon: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        loop {
            match self.paquets.poll_recv(cx) {
                Poll::Ready(Some(p)) if p.len() <= tampon.remaining() => {
                    tampon.put_slice(&p);
                    return Poll::Ready(Ok(()));
                }
                Poll::Ready(Some(_)) => {} // plus grand que le MTU annoncé : jeté
                Poll::Ready(None) => return Poll::Ready(Ok(())),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl AsyncWrite for Appareil {
    fn poll_write(self: Pin<&mut Self>, _: &mut Context<'_>, p: &[u8]) -> Poll<std::io::Result<usize>> {
        (self.sortie)(p);
        Poll::Ready(Ok(p.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

impl Moteur {
    /// `config` : {"proxy": {...}, "jeton": "..."}. À appeler dans un moteur tokio. `port` : celui des commandes.
    pub fn demarrer(config: &Value, port: u16, sortie: Sortie, garder: Garder) -> Moteur {
        let interieur = Arc::new(Interieur {
            proxy: RwLock::new(Proxy::de_json(&config["proxy"])),
            jeton: RwLock::new(config["jeton"].as_str().unwrap_or_default().to_owned()),
            noms: Mutex::default(),
            sante: Mutex::default(),
            compteurs: Compteurs::default(),
            generation: watch::Sender::new(0),
            sans_reseau: AtomicBool::new(false),
            sortie: sortie.clone(),
            garder,
            debut: Instant::now(),
        });
        let (entree, paquets) = mpsc::channel(PAQUETS_EN_ATTENTE);
        let mut tcp = TcpConfig::default();
        tcp.timeout = INACTIVITE;
        tcp.close_wait_timeout = Duration::from_secs(60);
        tcp.options = Some(vec![TcpOptions::MaximumSegmentSize(MTU - 60)]);
        let mut reglages = IpStackConfig::default();
        reglages.with_tcp_config(tcp);
        reglages.mtu_unchecked(MTU);
        let pile = IpStack::new(reglages, Appareil { paquets, sortie });
        let taches = vec![
            tokio::spawn(accepter(interieur.clone(), pile)),
            tokio::spawn(commandes(interieur.clone(), port)),
            tokio::spawn(verifier_au_debut(interieur.clone())),
        ];
        Moteur { interieur, entree, taches }
    }

    /// Un paquet IP envoyé par une app de l'iPhone.
    pub fn entrer(&self, p: &[u8]) {
        let i = &self.interieur;
        match paquets::trier(p) {
            // file pleine : jeté, TCP le renverra
            Tri::Tcp => drop(self.entree.try_send(p.to_vec())),
            Tri::Dns(u) => {
                i.compteurs.dns.fetch_add(1, Ordering::Relaxed);
                let reponse = i.noms.lock().unwrap().repondre(u.donnees);
                if let Some(r) = reponse.and_then(|r| paquets::repondre_udp(&u, &r)) {
                    (i.sortie)(&r);
                }
            }
            Tri::Refus(r) => {
                i.compteurs.udp_refuses.fetch_add(1, Ordering::Relaxed);
                (i.sortie)(&r);
            }
            Tri::Jeter => {}
        }
    }

    /// Wi-Fi ↔ 4G, ou plus rien : les connexions au proxy passaient par l'ancien réseau, on les ferme pour que les apps
    /// recommencent.
    pub fn reseau_change(&self, present: bool) {
        self.interieur.sans_reseau.store(!present, Ordering::Relaxed);
        self.interieur.generation.send_modify(|g| *g += 1);
    }

    pub fn etat(&self) -> Value {
        self.interieur.etat()
    }
}

impl Drop for Moteur {
    fn drop(&mut self) {
        self.interieur.generation.send_modify(|g| *g += 1);
        self.taches.iter().for_each(|t| t.abort());
    }
}

impl Interieur {
    fn etat(&self) -> Value {
        let c = &self.compteurs;
        let proxy = self.proxy.read().unwrap().as_ref().map(|p| json!({"hote": p.hote, "port": p.port, "utilisateur": p.utilisateur}));
        let s = self.sante.lock().unwrap();
        json!({
            "version": env!("CARGO_PKG_VERSION"), "actif_depuis": self.debut.elapsed().as_secs(), "proxy": proxy,
            "ip": s.ip, "ip_vue": s.ip_vue, "souci": s.souci, "dernier_succes": s.dernier_succes, "dernier_echec": s.dernier_echec,
            "envoyes": c.envoyes.load(Ordering::Relaxed), "recus": c.recus.load(Ordering::Relaxed),
            "ouvertes": c.ouvertes.load(Ordering::Relaxed), "total": c.total.load(Ordering::Relaxed),
            "refusees": c.refusees.load(Ordering::Relaxed), "dns": c.dns.load(Ordering::Relaxed),
            "udp_refuses": c.udp_refuses.load(Ordering::Relaxed),
        })
    }

    /// L'unique passage vers l'extérieur : le proxy, ou une erreur.
    async fn ouvrir(&self, cible: &str) -> Result<(tokio::net::TcpStream, Vec<u8>), Echec> {
        let proxy = self.proxy.read().unwrap().clone();
        let r = match &proxy {
            Some(p) => mandataire::ouvrir(p, cible).await,
            None => Err(Echec::Injoignable("aucun proxy réglé".into())),
        };
        // proxy changé pendant l'attente : ne rien dire du nouveau, et ne pas sortir par l'ancien
        if *self.proxy.read().unwrap() != proxy {
            return Err(Echec::Injoignable("proxy changé".into()));
        }
        let mut s = self.sante.lock().unwrap();
        match &r {
            Ok(_) => {
                s.dernier_succes = Some(maintenant());
                s.souci = None;
            }
            Err(Echec::Destination(_)) => {}
            Err(e) => {
                s.dernier_echec = Some(maintenant());
                s.souci = Some(if self.sans_reseau.load(Ordering::Relaxed) { "l'iPhone n'a pas de réseau".into() } else { e.to_string() });
            }
        }
        r
    }

    /// Ce que l'app veut joindre, tel que le proxy doit le recevoir. None : ne sort pas.
    fn cible(&self, a: SocketAddr) -> Option<String> {
        match a.ip() {
            IpAddr::V4(ip) if noms::inventee(ip) => self.noms.lock().unwrap().nom(ip).map(|n| format!("{n}:{}", a.port())),
            ip if locale(ip) => None,
            _ => Some(a.to_string()), // l'IPv6 est entre crochets
        }
        // Sans réseau, iOS fait repasser par le tunnel la connexion du tunnel au proxy (vu en coupant le Wi-Fi d'un SE) :
        // elle tournerait en rond.
        .filter(|c| self.proxy.read().unwrap().as_ref().is_none_or(|p| *c != format!("{}:{}", p.hote, p.port)))
    }

    /// L'adresse IP vue de l'extérieur, demandée à travers le proxy.
    #[allow(deprecated)] // ring : déjà dans le projet, et bien plus petit pour l'extension
    async fn verifier(&self) -> Result<String, String> {
        const HOTE: &str = "www.cloudflare.com";
        let essai = async {
            let (prise, debut) = self.ouvrir(&format!("{HOTE}:443")).await.map_err(|e| e.to_string())?;
            if !debut.is_empty() {
                return Err("réponse inattendue du proxy".to_owned());
            }
            let racines = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions().map_err(|e| e.to_string())?
                .with_root_certificates(racines).with_no_client_auth();
            let nom = rustls::pki_types::ServerName::try_from(HOTE).map_err(|e| e.to_string())?;
            let mut t = tokio_rustls::TlsConnector::from(Arc::new(config)).connect(nom, prise).await.map_err(|e| e.to_string())?;
            t.write_all(format!("GET /cdn-cgi/trace HTTP/1.1\r\nHost: {HOTE}\r\nConnection: close\r\n\r\n").as_bytes()).await.map_err(|e| e.to_string())?;
            let mut r = Vec::new();
            // certains serveurs ferment sans prévenir TLS : ce qui est reçu suffit
            let _ = t.take(16 * 1024).read_to_end(&mut r).await;
            ip_de_la_trace(&String::from_utf8_lossy(&r)).ok_or_else(|| "adresse IP illisible".to_owned())
        };
        let r = tokio::time::timeout(Duration::from_secs(30), essai).await.unwrap_or_else(|_| Err("pas de réponse".into()));
        let mut s = self.sante.lock().unwrap();
        s.ip = r.as_ref().ok().cloned();
        s.ip_vue = r.is_ok().then(maintenant);
        r
    }

    async fn commande(&self, d: &Value) -> Value {
        match d["commande"].as_str().unwrap_or_default() {
            "etat" => self.etat(),
            "verifier" => {
                let r = self.verifier().await;
                let mut e = self.etat();
                if let Err(x) = r {
                    e["erreur"] = json!(x);
                }
                e
            }
            // {"proxy": null} : plus de proxy, donc plus rien ne sort
            "proxy" => {
                let nouveau = Proxy::de_json(&d["proxy"]);
                if nouveau.is_none() && !d["proxy"].is_null() {
                    return json!({"erreur": "proxy illisible"});
                }
                let a_garder = json!({"proxy": d["proxy"], "jeton": *self.jeton.read().unwrap()}).to_string();
                if !(self.garder)(&a_garder) {
                    return json!({"erreur": "l'iPhone n'a pas gardé le proxy"});
                }
                *self.proxy.write().unwrap() = nouveau;
                *self.sante.lock().unwrap() = Sante::default();
                self.generation.send_modify(|g| *g += 1);
                self.etat()
            }
            _ => json!({"erreur": "commande inconnue"}),
        }
    }
}

fn ip_de_la_trace(r: &str) -> Option<String> {
    r.lines().find_map(|l| l.trim().strip_prefix("ip=")?.parse::<IpAddr>().ok()).map(|ip| ip.to_string())
}

/// Adresses qui n'ont de sens que sur place : le proxy n'a pas à les recevoir.
fn locale(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            a.is_private() || a.is_loopback() || a.is_link_local() || a.is_multicast() || a.is_broadcast() || a.is_unspecified()
                || (a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64) || a.octets()[0] == 0
        }
        IpAddr::V6(a) => match a.to_ipv4_mapped() {
            Some(v4) => locale(v4.into()),
            None => a.is_loopback() || a.is_unspecified() || a.is_multicast() || a.is_unique_local() || a.is_unicast_link_local(),
        },
    }
}

async fn accepter(i: Arc<Interieur>, mut pile: IpStack) {
    while let Ok(flux) = pile.accept().await {
        // le tri ne laisse passer que le TCP ; le reste serait jeté ici
        let IpStackStream::Tcp(app) = flux else { continue };
        if i.compteurs.ouvertes.fetch_add(1, Ordering::Relaxed) >= CONNEXIONS_MAX {
            i.compteurs.ouvertes.fetch_sub(1, Ordering::Relaxed);
            i.compteurs.refusees.fetch_add(1, Ordering::Relaxed);
            continue;
        }
        let i = i.clone();
        tokio::spawn(async move {
            i.compteurs.total.fetch_add(1, Ordering::Relaxed);
            let mut generation = i.generation.subscribe();
            generation.mark_unchanged();
            tokio::select! {
                bon = relayer(&i, app) => if !bon { i.compteurs.refusees.fetch_add(1, Ordering::Relaxed); },
                _ = generation.changed() => {}
            }
            i.compteurs.ouvertes.fetch_sub(1, Ordering::Relaxed);
        });
    }
}

/// Une connexion d'app, de bout en bout. Faux si elle n'est jamais sortie.
async fn relayer(i: &Interieur, mut app: IpStackTcpStream) -> bool {
    let cible = app.peer_addr();
    if cible.port() == 53 {
        return dns_en_tcp(i, app).await;
    }
    let Some(cible) = i.cible(cible) else { return false };
    let Ok((dehors, debut)) = i.ouvrir(&cible).await else { return false };
    if !debut.is_empty() && app.write_all(&debut).await.is_err() {
        return true;
    }
    let mut dehors = Compte { prise: dehors, interieur: i };
    let _ = tokio::io::copy_bidirectional_with_sizes(&mut app, &mut dehors, 16 * 1024, 16 * 1024).await;
    true
}

/// Compte les octets au passage.
struct Compte<'a> {
    prise: tokio::net::TcpStream,
    interieur: &'a Interieur,
}

impl AsyncRead for Compte<'_> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, tampon: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let avant = tampon.filled().len();
        let r = Pin::new(&mut self.prise).poll_read(cx, tampon);
        self.interieur.compteurs.recus.fetch_add((tampon.filled().len() - avant) as u64, Ordering::Relaxed);
        r
    }
}

impl AsyncWrite for Compte<'_> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, p: &[u8]) -> Poll<std::io::Result<usize>> {
        let r = Pin::new(&mut self.prise).poll_write(cx, p);
        if let Poll::Ready(Ok(n)) = &r {
            self.interieur.compteurs.envoyes.fetch_add(*n as u64, Ordering::Relaxed);
        }
        r
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.prise).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.prise).poll_shutdown(cx)
    }
}

async fn dns_en_tcp(i: &Interieur, mut app: IpStackTcpStream) -> bool {
    while let Ok(Ok(long)) = tokio::time::timeout(Duration::from_secs(15), app.read_u16()).await {
        let mut q = vec![0; long.into()];
        if app.read_exact(&mut q).await.is_err() {
            break;
        }
        let Some(r) = i.noms.lock().unwrap().repondre(&q) else { break };
        let mut envoi = (r.len() as u16).to_be_bytes().to_vec();
        envoi.extend(r);
        if app.write_all(&envoi).await.is_err() {
            break;
        }
    }
    let _ = app.shutdown().await;
    true
}

async fn verifier_au_debut(i: Arc<Interieur>) {
    for attente in [1, 5, 15, 60] {
        tokio::time::sleep(Duration::from_secs(attente)).await;
        if i.proxy.read().unwrap().is_some() && i.verifier().await.is_ok() {
            return;
        }
    }
}

/// Commandes de la ferme, par le câble : une ligne JSON avec le jeton, une ligne JSON en retour.
async fn commandes(i: Arc<Interieur>, port: u16) {
    loop {
        if let Ok(e) = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            while let Ok((s, _)) = e.accept().await {
                let i = i.clone();
                tokio::spawn(async move {
                    let _ = tokio::time::timeout(Duration::from_secs(45), une_commande(&i, s)).await;
                });
            }
        }
        // l'ancien processus tient encore le port, ou iOS a fermé l'écoute
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn une_commande(i: &Interieur, mut s: tokio::net::TcpStream) -> std::io::Result<()> {
    let (lecture, mut ecriture) = s.split();
    let mut ligne = String::new();
    BufReader::new(lecture.take(16 * 1024)).read_line(&mut ligne).await?;
    let d: Value = serde_json::from_str(&ligne).unwrap_or(Value::Null);
    let bon = {
        let j = i.jeton.read().unwrap();
        !j.is_empty() && egal(d["jeton"].as_str().unwrap_or_default(), &j)
    };
    // les autres apps de l'iPhone voient aussi ce port : sans le jeton, elles n'apprennent rien
    let r = if bon { i.commande(&d).await } else { json!({"erreur": "jeton refusé"}) };
    ecriture.write_all(format!("{r}\n").as_bytes()).await
}

fn egal(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

#[cfg(test)]
#[path = "essais.rs"]
mod essais;

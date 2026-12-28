//! iPhones sans câble : pilotés par le Wi-Fi, dans un tunnel chiffré, avec une clé créée une fois par le câble.
//! Tous les services d'iOS passent par ce tunnel (`own_tunnel`, vendor/idevice) ; WDA et sa vidéo, en direct sur le
//! réseau local. La session ne fait pas la différence.
//! Après un redémarrage, il faut le code une fois sur l'iPhone : avant, iOS ne répond à personne.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use idevice::provider::{IdeviceProvider, TunnelFuture};
use idevice::remote_pairing::{RemotePairingClient, RemotePairingLockdownService, RpPairingFile, RpPairingSocket, connect_tls_psk_tunnel_native};
use idevice::services::rsd::RsdHandshake;
use idevice::tcp::handle::AdapterHandle;
use idevice::{Idevice, IdeviceError, IdeviceService, pairing_file::PairingFile};
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::Iphone;

const HOTE: &str = "ios-scrcpy";
/// Port de jumelage d'iOS, ouvert sur le Wi-Fi quand le mode développeur est actif.
const PORT: u16 = 49152;
/// Numéro de branchement d'un iPhone sans câble : revenu sur l'USB, il en reçoit un vrai et sa session repart.
pub const SANS_CABLE: u32 = u32::MAX;

fn dossier() -> PathBuf {
    std::env::home_dir().unwrap_or_default().join(".local/share/scx/sans-fil")
}

fn cle(udid: &str) -> PathBuf {
    dossier().join(format!("{udid}.plist"))
}

fn fiche(udid: &str) -> PathBuf {
    dossier().join(format!("{udid}.json"))
}

/// Où l'iPhone a été vu : {identifiant, ip}
fn lire_fiche(udid: &str) -> Value {
    std::fs::read(fiche(udid)).ok().and_then(|t| serde_json::from_slice(&t).ok()).unwrap_or_default()
}

/// Écrit d'un coup (jamais à moitié), lisible par ce compte seulement.
fn ecrire(chemin: &Path, contenu: &[u8]) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dossier())?;
    let provisoire = chemin.with_extension(format!("{}.tmp", std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(&provisoire)?.write_all(contenu)?;
    Ok(std::fs::rename(&provisoire, chemin)?)
}

pub fn a_une_cle(udid: &str) -> bool {
    cle(udid).is_file() && lire_fiche(udid)["identifiant"].is_string()
}

/// L'iPhone sort de la ferme : cette machine ne garde pas de quoi le piloter.
pub fn oublier(udid: &str) {
    let _ = std::fs::remove_file(cle(udid));
    let _ = std::fs::remove_file(fiche(udid));
}

/// Crée la clé de cet iPhone, par le câble, une seule fois. Il doit être déverrouillé ; rien ne s'affiche.
pub async fn jumeler(iphone: &Iphone) -> Result<()> {
    let travail = async {
        let service = RemotePairingLockdownService::connect(&*iphone.provider).await.context("service de jumelage")?;
        let mut client = service.into_client(HOTE)?;
        client.attempt_pair_verify().await.context("prise de contact")?;
        let mut neuve = RpPairingFile::generate(HOTE);
        // sans cette vérification, qui échoue forcément, iOS laisse la demande de jumelage sans réponse
        let _ = client.validate_pairing(&mut neuve).await;
        // valeur fixe du protocole pour un iPhone, pas un code
        client.pair(&mut neuve, async || "000000".to_owned()).await.context("jumelage")?;
        let identifiant = &client.paired_peer_device()?.account_id;
        ecrire(&fiche(&iphone.udid), json!({"identifiant": identifiant}).to_string().as_bytes())?;
        ecrire(&cle(&iphone.udid), &neuve.to_bytes())
    };
    timeout(Duration::from_secs(20), travail).await.map_err(|_| anyhow!("l'iPhone n'a pas répondu"))?
}

async fn joindre(ip: IpAddr, port: u16, delai: Duration) -> Option<TcpStream> {
    timeout(delai, TcpStream::connect((ip, port))).await.ok()?.ok()
}

/// Quel iPhone répond ici ? Il le dit sans savoir qui demande.
async fn identifier(ip: IpAddr) -> Option<String> {
    let flux = joindre(ip, PORT, Duration::from_millis(1200)).await?;
    let mut client = RemotePairingClient::new(RpPairingSocket::new(flux), HOTE);
    let demande = async {
        client.attempt_pair_verify().await?;
        client.peer_identifier().await
    };
    timeout(Duration::from_secs(4), demande).await.ok()?.ok()
}

fn voisins(ip: IpAddr) -> Vec<IpAddr> {
    let IpAddr::V4(v4) = ip else { return Vec::new() };
    let [a, b, c, _] = v4.octets();
    if !v4.is_private() {
        return Vec::new(); // jamais ailleurs que sur un réseau local
    }
    (1..255).map(|d| Ipv4Addr::new(a, b, c, d).into()).collect()
}

/// Les iPhones de cette liste qui répondent sur le Wi-Fi. `partout` : aussi ceux qui ont changé d'adresse.
pub async fn chercher(udids: &[String], partout: bool) -> HashMap<String, IpAddr> {
    let mut attendus: HashMap<String, (String, Option<IpAddr>)> = HashMap::new();
    for u in udids.iter().filter(|u| a_une_cle(u)) {
        let f = lire_fiche(u);
        if let Some(id) = f["identifiant"].as_str() {
            attendus.insert(id.to_owned(), (u.clone(), f["ip"].as_str().and_then(|i| i.parse().ok())));
        }
    }
    let mut trouves = HashMap::new();
    let connues: HashSet<IpAddr> = attendus.values().filter_map(|a| a.1).collect();
    reperer(connues.iter().copied(), &mut attendus, &mut trouves).await;
    if partout && !attendus.is_empty() {
        // la carte réseau qui mène dehors, et les réseaux où ils étaient (rien n'est envoyé : UDP pas encore écrit)
        let ici = std::net::UdpSocket::bind("0.0.0.0:0").and_then(|s| s.connect("192.0.2.1:9").and_then(|_| s.local_addr())).ok().map(|a| a.ip());
        let autour: HashSet<IpAddr> = ici.into_iter().chain(connues.iter().copied()).flat_map(voisins).collect();
        reperer(autour.into_iter().filter(|i| !connues.contains(i)), &mut attendus, &mut trouves).await;
    }
    trouves
}

async fn reperer(ips: impl Iterator<Item = IpAddr>, attendus: &mut HashMap<String, (String, Option<IpAddr>)>, trouves: &mut HashMap<String, IpAddr>) {
    let essais: Vec<_> = ips.map(|ip| (ip, tokio::spawn(identifier(ip)))).collect();
    for (ip, essai) in essais {
        let Some((id, (udid, avant))) = essai.await.ok().flatten().and_then(|id| attendus.remove_entry(&id)) else { continue };
        if avant != Some(ip) {
            let _ = ecrire(&fiche(&udid), json!({"identifiant": id, "ip": ip.to_string()}).to_string().as_bytes());
        }
        trouves.insert(udid, ip);
    }
}

/// L'iPhone par le Wi-Fi, là où `chercher` l'a vu. None : pas de clé, ou il ne répond pas.
pub async fn trouver(udid: &str) -> Option<Iphone> {
    if !a_une_cle(udid) {
        return None;
    }
    let ip = lire_fiche(udid)["ip"].as_str()?.parse().ok()?;
    joindre(ip, PORT, Duration::from_secs(2)).await?;
    let provider = SansFil { udid: udid.to_owned(), ip, partage: Arc::default() };
    Some(Iphone { udid: udid.to_owned(), connexion: "Wi-Fi".into(), id_usb: SANS_CABLE, provider: Arc::new(provider) })
}

type Tunnel = (AdapterHandle, RsdHandshake);

/// Un iPhone joint par le Wi-Fi. Les demandes courtes se partagent un tunnel ; image, doigt et WDA ont le leur.
#[derive(Debug)]
struct SansFil {
    udid: String,
    ip: IpAddr,
    partage: Arc<Mutex<Option<(Tunnel, u16)>>>,
}

async fn ouvrir(udid: &str, ip: IpAddr) -> Result<(Tunnel, u16), IdeviceError> {
    let muet = || IdeviceError::from(std::io::Error::from(std::io::ErrorKind::TimedOut));
    let travail = async {
        let mut jumelage = RpPairingFile::read_from_file(cle(udid)).await?;
        let flux = joindre(ip, PORT, Duration::from_secs(3)).await.ok_or_else(muet)?;
        let mut client = RemotePairingClient::new(RpPairingSocket::new(flux), HOTE);
        client.attempt_pair_verify().await?;
        // surtout pas `connect` : sur un refus, il redemanderait un jumelage
        client.validate_pairing(&mut jumelage).await?;
        let port = client.create_tcp_listener().await?;
        let flux = joindre(ip, port, Duration::from_secs(3)).await.ok_or_else(muet)?;
        flux.set_nodelay(true)?;
        let tunnel = connect_tls_psk_tunnel_native(flux, client.encryption_key()).await?;
        let infos = &tunnel.info;
        let adresse = |a: &str| a.parse::<IpAddr>().map_err(|_| IdeviceError::UnexpectedResponse("adresse du tunnel".into()));
        let (nous, lui, rsd, mtu) = (adresse(&infos.client_address)?, adresse(&infos.server_address)?, infos.server_rsd_port, infos.mtu as usize);
        let mut a = idevice::tcp::adapter::Adapter::new(Box::new(tunnel.into_inner()), nous, lui);
        a.set_mss(mtu.saturating_sub(60));
        let mut a = a.to_async_handle();
        let poignee = RsdHandshake::new(a.connect(rsd).await?).await?;
        Ok(((a, poignee), rsd))
    };
    timeout(Duration::from_secs(12), travail).await.map_err(|_| muet())?
}

/// Le tunnel des demandes courtes, rouvert s'il ne répond plus.
async fn partage(udid: &str, ip: IpAddr, place: &Mutex<Option<(Tunnel, u16)>>) -> Result<Tunnel, IdeviceError> {
    let mut place = place.lock().await;
    if let Some((t, rsd)) = place.as_mut()
        && matches!(timeout(Duration::from_secs(3), t.0.connect(*rsd)).await, Ok(Ok(_)))
    {
        return Ok(t.clone());
    }
    let neuf = ouvrir(udid, ip).await?;
    Ok(place.insert(neuf).0.clone())
}

impl IdeviceProvider for SansFil {
    fn connect(&self, port: u16) -> std::pin::Pin<Box<dyn Future<Output = Result<Idevice, IdeviceError>> + Send>> {
        // une app (WDA, sa vidéo) : en direct, iOS ne la laisse pas répondre dans le tunnel
        let ip = self.ip;
        Box::pin(async move {
            let flux = joindre(ip, port, Duration::from_secs(4)).await.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::TimedOut))?;
            flux.set_nodelay(true)?;
            Ok(Idevice::new(Box::new(flux), "scx"))
        })
    }

    fn label(&self) -> &str {
        "scx"
    }

    fn get_pairing_file(&self) -> std::pin::Pin<Box<dyn Future<Output = Result<PairingFile, IdeviceError>> + Send>> {
        // jamais demandé : par son tunnel, iOS n'attend pas de session lockdown
        Box::pin(async { Err(IdeviceError::NotFound) })
    }

    fn own_tunnel(&self, fresh: bool) -> Option<TunnelFuture> {
        let (udid, ip, place) = (self.udid.clone(), self.ip, self.partage.clone());
        Some(Box::pin(async move { if fresh { Ok(ouvrir(&udid, ip).await?.0) } else { partage(&udid, ip, &place).await } }))
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn voisins_du_reseau_local_seulement() {
        assert_eq!(voisins("192.168.1.30".parse().unwrap()).len(), 254);
        assert!(voisins("100.64.0.1".parse().unwrap()).is_empty() && voisins("8.8.8.8".parse().unwrap()).is_empty());
    }
}

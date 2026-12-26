//! La vidéo HEVC de l'iPhone par le DisplayService de CoreDevice (celui de « View Screen » dans Xcode ; iOS 27+,
//! image développeur montée), sans pymobiledevice3 : tunnel CoreDevice en espace utilisateur, offre de
//! négociation, RTP reçu en UDP dans le tunnel, RTCP renvoyé (rapports chaque seconde, PLI pour une image clef).
//!
//! Comme la session Python (serveur de pymobiledevice3) : le son est ouvert d'abord sur le même identifiant de
//! session (l'iPhone traite sinon la vidéo seule en client de second rang et bride l'encodeur), une image où un
//! paquet manque est jetée et une image clef redemandée (anti-mosaïque), et une session muette 5 s est relancée,
//! avec retenue : des relances à la chaîne bloquent le service de l'iPhone une bonne minute.

use crate::diffusion::{Demande, Diffuseur};
use crate::doigt::{self, Tunnel};
use crate::hevc::{Assembleur, Sortie};
use crate::{offre, rtp};
use anyhow::{Context, Result, anyhow, bail};
use idevice::ReadWrite;
use idevice::provider::IdeviceProvider;
use idevice::services::core_device::DisplayServiceClient;
use idevice::tcp::handle::UdpSocketHandle;
use idevice::xpc::{Dictionary as Xpc, XPCObject};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

pub const SERVICE: &str = "com.apple.coredevice.displayservice";
/// l'iPhone muet (ni RTP ni rapport d'émission, qu'il envoie chaque seconde même écran immobile) : relance
const SILENCE: Duration = Duration::from_secs(5);
const ENTRE_RELANCES: Duration = Duration::from_secs(15);
/// pas deux demandes d'image clef plus près que ça : une rafale de PLI fige ou abîme l'encodeur
const ENTRE_CLEFS: Duration = Duration::from_millis(700);

type Rw = Box<dyn ReadWrite + 'static>;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Genre {
    Video,
    Son,
}

/// Une session média de l'iPhone (vidéo ou son) : la connexion qui l'a lancée (gardée ouverte), le port UDP
/// du tunnel où arrive le RTP, et de quoi renvoyer le RTCP.
pub struct Media {
    pub udp: UdpSocketHandle,
    /// port de l'iPhone pour le RTCP (SourcePort)
    pub port_iphone: u16,
    pub nous: u32,
    pub iphone: u32,
    _service: DisplayServiceClient<Rw>,
}

impl Media {
    pub async fn envoyer(&self, paquet: Vec<u8>) {
        if self.port_iphone != 0 {
            let _ = self.udp.send_to(self.port_iphone, paquet).await;
        }
    }
}

fn int(v: i64) -> XPCObject {
    let mut d = Xpc::new();
    d.insert("int".into(), XPCObject::Int64(v));
    XPCObject::Dictionary(d)
}

/// Le dictionnaire de `startmediastream`, champ pour champ comme Xcode (et pymobiledevice3).
pub fn parametres(genre: Genre, recepteur: &str, port: u16, emetteur: &str, offre: Vec<u8>, session: uuid::Uuid) -> Xpc {
    let mut options = Xpc::new();
    options.insert("AVCMediaStreamNegotiatorAccessNetworkType".into(), int(1));
    options.insert("AVCMediaStreamNegotiatorTransportProtocolType".into(), int(2));
    if genre == Genre::Video {
        let mut mode = Xpc::new();
        mode.insert("string".into(), XPCObject::String("DisplayByID".into()));
        options.insert("CoreDeviceVideoDisplayMode".into(), XPCObject::Dictionary(mode));
        options.insert("VideoStreamForDisplayID".into(), int(1));
    }
    let mut id = Xpc::new();
    id.insert("uuid".into(), XPCObject::Uuid(session));
    options.insert("avcMediaStreamOptionClientSessionID".into(), XPCObject::Dictionary(id));
    let mut p = Xpc::new();
    p.insert("clientSupportedFeatures".into(), XPCObject::UInt64(140));
    p.insert("direction".into(), XPCObject::String("output".into()));
    p.insert("negotiatorOffer".into(), XPCObject::Data(offre));
    p.insert("options".into(), XPCObject::Dictionary(options));
    p.insert("receiverIP".into(), XPCObject::String(recepteur.into()));
    p.insert("receiverPort".into(), XPCObject::UInt64(port as u64));
    p.insert("senderIP".into(), XPCObject::String(emetteur.into()));
    p.insert("timeout".into(), XPCObject::UInt64(20));
    p.insert("type".into(), XPCObject::String(if genre == Genre::Video { "video" } else { "audio" }.into()));
    p
}

fn nombre(v: Option<&plist::Value>) -> u64 {
    match v {
        Some(plist::Value::Integer(i)) => i.as_unsigned().or(i.as_signed().map(|n| n as u64)).unwrap_or(0),
        Some(plist::Value::Real(r)) => *r as u64,
        Some(plist::Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// (port RTCP de l'iPhone, notre SSRC, celui de l'iPhone) dans la réponse : les noms sont du point de vue de
/// l'iPhone (LocalSSRC est le sien).
pub fn lire_reponse(r: &plist::Value) -> (u16, u32, u32) {
    let c = r.as_dictionary().and_then(|d| d.get("connection")).and_then(|c| c.as_dictionary()).and_then(|c| c.get("streamConfig")).and_then(|c| c.as_dictionary());
    let Some(c) = c else { return (0, 0, 0) };
    (nombre(c.get("SourcePort")) as u16, nombre(c.get("RemoteSSRC")) as u32, nombre(c.get("LocalSSRC")) as u32)
}

fn erreur_lisible(e: idevice::IdeviceError) -> anyhow::Error {
    let t = format!("{e:?}");
    if t.contains("9022") {
        anyhow!("l'appareil photo ou le micro de l'iPhone est pris par une app (Appareil photo, Dictaphone…) : quitte-la, la recopie ne démarre pas sinon")
    } else {
        anyhow!("{}", t.chars().take(400).collect::<String>())
    }
}

/// Lance une session média dans ce tunnel.
pub async fn ouvrir(t: &mut Tunnel, genre: Genre, session: uuid::Uuid) -> Result<Media> {
    let mut service = doigt::relier::<DisplayServiceClient<Rw>>(t).await.context("service d'affichage de CoreDevice")?;
    let udp = t.adaptateur.bind_udp(0).await.context("port UDP du tunnel")?;
    let appel = uuid::Uuid::new_v4().to_string().to_uppercase();
    let mut alea = [0u8; 4];
    let _ = getrandom::fill(&mut alea);
    let id = u32::from_ne_bytes(alea);
    let offre = match genre {
        Genre::Video => offre::offre_video(&appel, id)?,
        Genre::Son => offre::offre_son(&appel, id)?,
    };
    let p = parametres(genre, &t.adaptateur.host_ip().to_string(), udp.local_port(), &t.adaptateur.peer_ip().to_string(), offre, session);
    let r = tokio::time::timeout(Duration::from_secs(25), service.start_media_stream_action(p))
        .await
        .map_err(|_| anyhow!("l'iPhone ne répond pas au démarrage du flux (service occupé ?)"))?
        .map_err(erreur_lisible)?;
    let (port_iphone, nous, iphone) = lire_reponse(&r);
    Ok(Media { udp, port_iphone, nous, iphone, _service: service })
}

/// Questions au service d'affichage, à 1 s d'écart, avant de conclure qu'il ne filme pas.
const ESSAIS_ECRAN: u32 = 4;

/// Le service d'affichage peut-il filmer cet iPhone ? (iOS 27+, image développeur de la même version)
pub async fn verifier(provider: &dyn IdeviceProvider) -> Result<()> {
    let mut t = tokio::time::timeout(Duration::from_secs(30), doigt::tunnel(provider)).await.map_err(|_| anyhow!("tunnel : pas de réponse"))??;
    if !t.rsd.services.contains_key(SERVICE) {
        bail!("service d'affichage de CoreDevice absent : il faut iOS 27+ et l'image développeur de la même version d'iOS");
    }
    let mut s = doigt::relier::<DisplayServiceClient<Rw>>(&mut t).await.context("service d'affichage de CoreDevice")?;
    // juste après le montage de l'image développeur, le service répond avant d'avoir trouvé l'écran
    let mut filme = false;
    for essai in 0..ESSAIS_ECRAN {
        if essai > 0 {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let info = tokio::time::timeout(Duration::from_secs(15), s.get_media_support_info_action()).await.map_err(|_| anyhow!("service d'affichage : pas de réponse"))?;
        filme = format!("{:?}", info.map_err(erreur_lisible)?).contains("Primary video display");
        if filme {
            break;
        }
    }
    if !filme {
        bail!("pas de flux vidéo CoreDevice sur cet iPhone (son service d'affichage n'offre pas de vidéo avant iOS 27) : utilise --video wda");
    }
    Ok(())
}

/// Arrête toutes les sessions média de l'iPhone (fin de session) : sans ça, il reste « observé à distance »,
/// pastille de recopie allumée, appareil photo et micro bloqués.
pub async fn arreter_tout(provider: &dyn IdeviceProvider) {
    let essai = async {
        let mut t = doigt::tunnel(provider).await?;
        let mut s = doigt::relier::<DisplayServiceClient<Rw>>(&mut t).await?;
        s.stop_media_stream().await.map_err(|e| anyhow!("{e:?}"))?;
        anyhow::Ok(())
    };
    let _ = tokio::time::timeout(Duration::from_secs(8), essai).await;
}

/// Où en est la demande d'image clef : envoyée quand, combien de fois sans réponse.
struct Clef {
    derniere: Option<Instant>,
    en_attente: bool,
    /// attente commencée quand (l'iPhone ne donne pas plus d'une image clef toutes les ~1,5 s)
    depuis: Option<Instant>,
    /// images reçues pendant l'attente
    images: u32,
    essais: u32,
    fir: u8,
}

impl Clef {
    /// Demande une image clef si le délai le permet, sinon la garde pour plus tard.
    async fn demander(&mut self, m: &Media, plus_haut: u32) {
        if !self.en_attente {
            self.depuis = Some(Instant::now());
            self.images = 0;
        }
        self.en_attente = true;
        self.relancer(m, plus_haut).await;
    }

    async fn relancer(&mut self, m: &Media, plus_haut: u32) {
        // la première tout de suite (0,7 s au moins après la précédente), les suivantes toutes les 1,5 s : l'encodeur
        // plafonne de lui-même, une rafale ne donne rien de plus
        let ecart = if self.essais == 0 { ENTRE_CLEFS } else { Duration::from_millis(1500) };
        // écran immobile (rien n'arrive) : inutile d'insister, la demande repartira avec les images
        let immobile = self.essais >= 3 && self.images == 0;
        if !self.en_attente || immobile || self.derniere.is_some_and(|t| t.elapsed() < ecart) || m.iphone == 0 {
            return;
        }
        // un PLI, puis PLI et FIR ensemble si l'encodeur ne répond pas (selon les versions d'iOS, il suit l'un
        // ou l'autre)
        // en paquet composé (rapport de réception d'abord, RFC 3550 § 6.1) : un PLI seul est ignoré
        let mut p = rtp::rapport(m.nous, m.iphone, plus_haut);
        p.extend_from_slice(&rtp::pli(m.nous, m.iphone));
        if self.essais >= 1 {
            self.fir = self.fir.wrapping_add(1);
            p.extend_from_slice(&rtp::fir(m.nous, m.iphone, self.fir));
        }
        m.envoyer(p).await;
        self.derniere = Some(Instant::now());
        self.essais += 1;
    }

    fn recue(&mut self) {
        self.en_attente = false;
        self.depuis = None;
        self.essais = 0;
    }
}

/// Pourquoi une session vidéo s'est arrêtée
enum Fin {
    /// l'iPhone n'envoie plus rien, ou l'encodeur ignore les demandes d'image clef : nouvelle session
    Relancer(String),
    /// bouton « Relancer » de la page : tout de suite, sans la retenue
    Demandee,
    /// la session de scx s'arrête
    Arret,
}

/// Tourne tant que la session vit : vidéo CoreDevice vers le diffuseur.
pub async fn source(
    s: Arc<crate::session::Session>,
    provider: Arc<dyn IdeviceProvider>,
    diffuseur: Arc<Diffuseur>,
    mut demandes: mpsc::UnboundedReceiver<Demande>,
    session: uuid::Uuid,
    journal: impl Fn(String) + Send + Sync + 'static,
) {
    let mut derniere_relance: Option<Instant> = None;
    let mut relances_vaines = 0u32;
    loop {
        // retenue entre deux sessions (le service se bloque sinon), plus longue après des relances sans effet
        if let Some(t) = derniere_relance {
            let pause = if relances_vaines >= 3 { Duration::from_secs(60) } else { ENTRE_RELANCES };
            let reste = pause.saturating_sub(t.elapsed());
            if !reste.is_zero() {
                let fin = tokio::time::sleep(reste);
                tokio::pin!(fin);
                loop {
                    tokio::select! {
                        _ = &mut fin => break,
                        d = demandes.recv() => match d {
                            None => return,
                            Some(Demande::Relancer) => break,
                            Some(_) => {}
                        },
                    }
                }
            }
        }
        derniere_relance = Some(Instant::now());
        let dormait = s.dort().await;
        let ouverture = async {
            let mut t = tokio::time::timeout(Duration::from_secs(30), doigt::tunnel(&*provider)).await.map_err(|_| anyhow!("tunnel : pas de réponse"))??;
            let m = ouvrir(&mut t, Genre::Video, session).await?;
            anyhow::Ok((t, m))
        };
        let (_tunnel, media) = match ouverture.await {
            Ok(x) => x,
            Err(e) => {
                journal(format!("vidéo CoreDevice : {e:#}"));
                diffuseur.annoncer(&format!("Vidéo CoreDevice : {e:#}"), 0);
                relances_vaines += 1;
                continue;
            }
        };
        if dormait {
            s.clone().rendormir_apres_ouverture();
        }
        if media.iphone == 0 || media.port_iphone == 0 {
            journal("vidéo CoreDevice : réponse sans SSRC ni port RTCP, pas de rapports (l'iPhone coupera dans ~25 s)".into());
        }
        match recevoir(&media, &diffuseur, &mut demandes, &journal).await {
            (Fin::Arret, _) => return,
            (Fin::Demandee, _) => {
                journal("vidéo CoreDevice : relance demandée".into());
                derniere_relance = None;
                relances_vaines = 0;
            }
            (Fin::Relancer(pourquoi), recu) => {
                journal(format!("vidéo CoreDevice : {pourquoi} : nouvelle session"));
                relances_vaines = if recu { 0 } else { relances_vaines + 1 };
            }
        }
    }
}

/// Reçoit une session jusqu'à son silence. Rend aussi « quelque chose est arrivé ».
async fn recevoir(
    m: &Media,
    diffuseur: &Diffuseur,
    demandes: &mut mpsc::UnboundedReceiver<Demande>,
    journal: &(impl Fn(String) + Send + Sync),
) -> (Fin, bool) {
    let debut = Instant::now();
    let mut dernier_paquet: Option<Instant> = None;
    let mut asm = Assembleur::nouveau();
    let mut attend_clef = true;
    let mut clef = Clef { derniere: None, en_attente: false, depuis: None, images: 0, essais: 0, fir: 0 };
    let mut plus_haut = 0u32;
    let mut recus = 0u64;
    let mut reglages_publies = false;
    // stats du journal
    let (mut images, mut octets, mut perdues, mut stats) = (0u64, 0u64, 0u64, Instant::now());
    let mut tic = tokio::time::interval(Duration::from_millis(100));
    tic.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut tours = 0u64;
    loop {
        tokio::select! {
            dg = m.udp.recv() => {
                let Ok(dg) = dg else { return (Fin::Relancer("tunnel fermé".into()), recus > 0) };
                dernier_paquet = Some(Instant::now());
                let Some((seq, marqueur, charge)) = rtp::rtp(&dg.data) else { continue };
                if recus == 0 && dg.data.len() >= 12 {
                    let ssrc = u32::from_be_bytes([dg.data[8], dg.data[9], dg.data[10], dg.data[11]]);
                    if ssrc != m.iphone {
                        journal(format!("vidéo CoreDevice : SSRC des paquets {ssrc:#x}, annoncé {:#x}", m.iphone));
                    }
                }
                recus += 1;
                plus_haut = rtp::etendre(plus_haut, seq);
                match asm.paquet(seq, marqueur, charge) {
                    Some(Sortie::Image { clef: est_clef, donnees }) => {
                        if clef.en_attente {
                            clef.images += 1;
                        }
                        if asm.parametres_changes && let Some(r) = asm.reglages() {
                            asm.parametres_changes = false;
                            diffuseur.publier(16, r.to_string().as_bytes());
                            if reglages_publies {
                                journal(format!("vidéo CoreDevice : nouveaux réglages {}", r["codec"]));
                            }
                            reglages_publies = true;
                            // la page reconfigure son décodeur en différé et laisse passer cette image clef :
                            // une autre suivra
                            clef.en_attente = true;
                            clef.depuis = Some(Instant::now());
                            clef.images = 0;
                            clef.essais = 0;
                            clef.derniere = Some(Instant::now());
                        } else if est_clef {
                            clef.recue();
                        }
                        if est_clef {
                            attend_clef = false;
                        }
                        if attend_clef || !reglages_publies {
                            continue;
                        }
                        images += 1;
                        octets += donnees.len() as u64;
                        diffuseur.publier(if est_clef { 0 } else { 1 }, &donnees);
                    }
                    Some(Sortie::Perdue) => {
                        perdues += 1;
                        attend_clef = true;
                        clef.demander(m, plus_haut).await;
                    }
                    None => {}
                }
            }
            d = demandes.recv() => match d {
                Some(Demande::Clef) => clef.demander(m, plus_haut).await,
                Some(Demande::Relancer) => return (Fin::Demandee, recus > 0),
                Some(_) => {}
                None => return (Fin::Arret, recus > 0),
            },
            _ = tic.tick() => {
                tours += 1;
                clef.relancer(m, plus_haut).await;
                if tours % 10 == 0 && recus > 0 {
                    m.envoyer(rtp::rapport(m.nous, m.iphone, plus_haut)).await;
                }
                let muet = dernier_paquet.map_or(debut.elapsed(), |t| t.elapsed());
                if muet > SILENCE {
                    return (Fin::Relancer(format!("rien reçu depuis {} s", muet.as_secs())), recus > 0);
                }
                // l'encodeur ignore les demandes d'image clef (à moitié bloqué) : une session neuve en donne une. Un
                // écran immobile n'envoie rien, image clef comprise : seulement si des images arrivent quand même
                if clef.depuis.is_some_and(|t| t.elapsed() > Duration::from_secs(10)) && clef.images >= 60 && diffuseur.regarde() {
                    return (Fin::Relancer("l'iPhone n'envoie plus d'image clef".into()), recus > 0);
                }
                if stats.elapsed() >= Duration::from_secs(60) {
                    let s = stats.elapsed().as_secs_f64();
                    if images > 0 || perdues > 0 {
                        journal(format!("vidéo CoreDevice : {:.1} i/s, {:.2} Mbit/s, {perdues} image(s) perdue(s)", images as f64 / s, octets as f64 * 8.0 / s / 1e6));
                    }
                    (images, octets, perdues, stats) = (0, 0, 0, Instant::now());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parametres_comme_xcode() {
        let id = uuid::Uuid::nil();
        let p = parametres(Genre::Video, "fd00::1", 4000, "fd00::2", vec![1, 2], id);
        assert!(matches!(p["receiverPort"], XPCObject::UInt64(4000)));
        assert!(matches!(p["clientSupportedFeatures"], XPCObject::UInt64(140)));
        assert!(matches!(&p["type"], XPCObject::String(s) if s == "video"));
        let XPCObject::Dictionary(o) = &p["options"] else { panic!() };
        assert!(o.contains_key("VideoStreamForDisplayID"));
        let s = parametres(Genre::Son, "a", 1, "b", vec![], id);
        let XPCObject::Dictionary(o) = &s["options"] else { panic!() };
        assert!(!o.contains_key("VideoStreamForDisplayID"));
        assert!(matches!(&s["type"], XPCObject::String(t) if t == "audio"));
    }

    #[test]
    fn reponse_de_l_iphone() {
        let mut c = plist::Dictionary::new();
        c.insert("SourcePort".into(), plist::Value::Integer(51234u64.into()));
        c.insert("LocalSSRC".into(), plist::Value::Integer(0xdead_beefu64.into()));
        c.insert("RemoteSSRC".into(), plist::Value::Integer(42u64.into()));
        let mut con = plist::Dictionary::new();
        con.insert("streamConfig".into(), plist::Value::Dictionary(c));
        let mut r = plist::Dictionary::new();
        r.insert("connection".into(), plist::Value::Dictionary(con));
        assert_eq!(lire_reponse(&plist::Value::Dictionary(r)), (51234, 42, 0xdead_beef));
        assert_eq!(lire_reponse(&plist::Value::Boolean(true)), (0, 0, 0));
    }
}

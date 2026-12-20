//! Le doigt, le clavier, les boutons et les services CoreDevice (presse-papiers, rotation, apps, capture), par un
//! tunnel CoreDevice monté en espace utilisateur dans la session : ni go-ios ni pymobiledevice3.
//!
//! Une seule tâche possède la connexion HID ; les ordres lui arrivent par un canal. Une suite de mouvements est
//! réduite au DERNIER (poser, lever et le reste ne sont jamais sautés) : sinon le retard grandit tant qu'on bouge.

use anyhow::{Context, Result, anyhow, bail};
use idevice::provider::{IdeviceProvider, RsdProvider};
use idevice::services::core_device::AppServiceClient;
use idevice::services::core_device::{ButtonState, IndigoHidClient, TOUCHSCREEN_STATE_CONTACT, TOUCHSCREEN_STATE_RELEASE, UniversalHidServiceClient};
use idevice::services::core_device::{OrientationServiceClient, RotationDirection};
use idevice::services::core_device::PasteboardServiceClient;
use idevice::services::dvt::location_simulation::LocationSimulationClient;
use idevice::services::dvt::remote_server::RemoteServerClient;
use idevice::services::core_device_proxy::CoreDeviceProxy;
use idevice::services::rsd::RsdHandshake;
use idevice::{IdeviceService, ReadWrite, RsdService};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};

const PLEIN: f64 = 65535.0;
/// la cadence d'échantillonnage d'un vrai doigt
const HZ: f64 = 120.0;
/// surface du clavier virtuel de l'iPhone
const CLAVIER: u64 = 512;
const MAJ: u8 = 0xE1;
const CMD: u8 = 0xE3;

type Reponse<T> = oneshot::Sender<Result<T>>;

pub enum Ordre {
    Poser(f64, f64),
    Bouger(f64, f64),
    Lever(Option<(f64, f64)>),
    Glisser { x1: f64, y1: f64, x2: f64, y2: f64, ms: u64 },
    /// renvoie les caractères ignorés (absents de la table)
    Taper(String, Reponse<String>),
    /// le code de l'iPhone au pavé numérique (chiffres quelle que soit la disposition)
    Code(String),
    Bouton(String, Reponse<()>),
    App(String, Reponse<()>),
    /// ouvre l'app sans attendre la réponse : verrouillé, iOS affiche son invite et ne répond qu'après
    AppEnFond(String),
    /// (bundle, url) : l'app ouvre l'URL (payloadURL de CoreDevice, comme devicectl --payload-url)
    Url(String, String, Reponse<()>),
    /// renvoie le nombre de processus arrêtés
    FermerApp(String, Reponse<usize>),
    PresseLire(Reponse<String>),
    PresseEcrire(String, Reponse<()>),
    Tourner(String, Reponse<String>),
    /// position GPS simulée (latitude, longitude) ; None : retour à la vraie position
    Position(Option<(f64, f64)>, Reponse<()>),
}

#[derive(Clone)]
pub struct Doigt {
    tx: mpsc::UnboundedSender<Ordre>,
    pub ios: String,
}

impl Doigt {
    pub fn vivant(&self) -> bool {
        !self.tx.is_closed()
    }

    pub fn envoyer(&self, o: Ordre) -> Result<()> {
        self.tx.send(o).map_err(|_| anyhow!("le doigt HID s'est arrêté"))
    }

    async fn demander<T>(&self, f: impl FnOnce(Reponse<T>) -> Ordre, delai: Duration) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        self.envoyer(f(tx))?;
        tokio::time::timeout(delai, rx).await.map_err(|_| anyhow!("l'iPhone ne répond pas"))?.map_err(|_| anyhow!("le doigt HID s'est arrêté"))?
    }

    pub async fn bouton(&self, nom: &str) -> Result<()> {
        let nom = nom.to_owned();
        self.demander(|r| Ordre::Bouton(nom, r), Duration::from_secs(30)).await
    }
    pub async fn taper(&self, texte: &str) -> Result<String> {
        let t = texte.to_owned();
        self.demander(|r| Ordre::Taper(t, r), Duration::from_secs(120)).await
    }
    pub async fn app(&self, bundle: &str) -> Result<()> {
        let b = bundle.to_owned();
        self.demander(|r| Ordre::App(b, r), Duration::from_secs(30)).await
    }
    /// Fait ouvrir une URL par une app (shortcuts://, prefs:…), sans WDA ni toucher l'écran
    pub async fn url(&self, bundle: &str, url: &str) -> Result<()> {
        let (b, u) = (bundle.to_owned(), url.to_owned());
        self.demander(|r| Ordre::Url(b, u, r), Duration::from_secs(30)).await
    }
    /// `paquet` : le chemin de l'app sur l'iPhone (installation_proxy, clef Path)
    pub async fn fermer_app(&self, paquet: &str) -> Result<usize> {
        let b = paquet.to_owned();
        self.demander(|r| Ordre::FermerApp(b, r), Duration::from_secs(30)).await
    }
    pub async fn presse_lire(&self) -> Result<String> {
        self.demander(Ordre::PresseLire, Duration::from_secs(30)).await
    }
    pub async fn presse_ecrire(&self, texte: &str) -> Result<()> {
        let t = texte.to_owned();
        self.demander(|r| Ordre::PresseEcrire(t, r), Duration::from_secs(30)).await
    }
    /// Position GPS simulée (image développeur, service DVT) ; None : la vraie position rétablie.
    pub async fn position(&self, p: Option<(f64, f64)>) -> Result<()> {
        self.demander(|r| Ordre::Position(p, r), Duration::from_secs(30)).await
    }
    pub async fn tourner(&self, sens: &str) -> Result<String> {
        let s = sens.to_owned();
        self.demander(|r| Ordre::Tourner(s, r), Duration::from_secs(30)).await
    }
}

/// Le tunnel CoreDevice et sa poignée RSD
pub struct Tunnel {
    pub adaptateur: idevice::tcp::handle::AdapterHandle,
    pub rsd: RsdHandshake,
}

pub async fn tunnel(provider: &dyn IdeviceProvider) -> Result<Tunnel> {
    let proxy = CoreDeviceProxy::connect(provider).await.context("tunnel CoreDevice")?;
    let port = proxy.tunnel_info().server_rsd_port;
    let mut adaptateur = proxy.create_software_tunnel()?.to_async_handle();
    let flux = adaptateur.connect_to_service_port(port).await.context("port RSD")?;
    let rsd = RsdHandshake::new(flux).await.context("poignée RSD")?;
    Ok(Tunnel { adaptateur, rsd })
}

/// Monte le tunnel et le doigt ; la tâche s'arrête quand la connexion à l'iPhone est coupée.
pub async fn demarrer(provider: Arc<dyn IdeviceProvider>, azerty: bool) -> Result<Doigt> {
    let mut t = tokio::time::timeout(Duration::from_secs(30), tunnel(&*provider)).await.map_err(|_| anyhow!("tunnel : pas de réponse"))??;
    let ios = t.rsd.services.get("com.apple.coredevice.hid.universalhidservice").map(|_| ());
    if ios.is_none() {
        bail!("service HID absent : il faut l'image développeur de la même version d'iOS");
    }
    let hid = relier::<UniversalHidServiceClient<Rw>>(&mut t).await.context("service HID")?;
    let (tx, rx) = mpsc::unbounded_channel();
    let version = String::new();
    tokio::spawn(boucle(t, hid, rx, table(azerty)));
    Ok(Doigt { tx, ios: version })
}


type Rw = Box<dyn ReadWrite + 'static>;

pub(crate) type Futur<T> = std::pin::Pin<Box<dyn std::future::Future<Output = std::result::Result<T, idevice::IdeviceError>> + Send>>;

/// Un service RSD par le tunnel. Comme `RsdHandshake::connect`, mais en futur « Send » mis en boîte ici, où le
/// type est connu : dans la tâche du doigt, le compilateur ne sait plus le prouver (durées de vie d'ordre supérieur).
pub(crate) fn relier<T: RsdService + Send + 'static>(t: &mut Tunnel) -> Futur<T> {
    let nom = T::rsd_service_name().to_string();
    let port = t.rsd.services.get(&nom).map(|s| s.port);
    let mut a = t.adaptateur.clone();
    Box::pin(async move {
        let port = port.ok_or(idevice::IdeviceError::ServiceNotFound)?;
        let flux: Rw = Box::new(a.connect(port).await?);
        T::from_stream(flux).await
    })
}
fn connecter_apps(t: &mut Tunnel) -> Futur<AppServiceClient<Rw>> {
    relier(t)
}
fn connecter_boutons(t: &mut Tunnel) -> Futur<IndigoHidClient<Rw>> {
    relier(t)
}
fn connecter_presse(t: &mut Tunnel) -> Futur<PasteboardServiceClient<Rw>> {
    relier(t)
}
fn connecter_instruments(t: &mut Tunnel) -> Futur<RemoteServerClient<Rw>> {
    relier(t)
}
fn connecter_rotation(t: &mut Tunnel) -> Futur<OrientationServiceClient<Rw>> {
    relier(t)
}

struct Services {
    t: Tunnel,
    boutons: Option<IndigoHidClient<Box<dyn ReadWrite>>>,
    apps: Option<AppServiceClient<Box<dyn ReadWrite>>>,
    presse: Option<PasteboardServiceClient<Box<dyn ReadWrite>>>,
    rotation: Option<OrientationServiceClient<Box<dyn ReadWrite>>>,
    /// la tâche qui garde la simulation de position ouverte (fermée, iOS 17+ oublie la position)
    lieu: Option<mpsc::UnboundedSender<Lieu>>,
}

fn coupure(e: &idevice::IdeviceError) -> bool {
    let t = format!("{e:?}").to_lowercase();
    ["socket", "reset", "broken", "closed", "eof", "abort"].iter().any(|m| t.contains(m))
}

async fn boucle(
    t: Tunnel,
    mut hid: UniversalHidServiceClient<Box<dyn ReadWrite>>,
    mut rx: mpsc::UnboundedReceiver<Ordre>,
    touches: HashMap<char, (u8, bool)>,
) {
    let mut s = Services { t, boutons: None, apps: None, presse: None, rotation: None, lieu: None };
    let (mut x, mut y) = (0.5f64, 0.5f64);
    let mut pose = false;
    let mut pose_depuis = Instant::now();
    let mut prochain = Instant::now();
    let mut file: Vec<Ordre> = Vec::new();
    let pos = |v: f64| (v.clamp(0.0, 1.0) * PLEIN) as u16;
    loop {
        // les ordres arrivés : une suite de mouvements réduite au dernier
        if file.is_empty() {
            let attente = if pose { prochain.saturating_duration_since(Instant::now()) } else { Duration::from_secs(3600) };
            tokio::select! {
                o = rx.recv() => match o { Some(o) => file.push(o), None => break },
                _ = tokio::time::sleep(attente) => {}
            }
            while let Ok(o) = rx.try_recv() {
                if let (Ordre::Bouger(..), Some(Ordre::Bouger(..))) = (&o, file.last()) {
                    file.pop();
                }
                file.push(o);
            }
        }
        // doigt posé : un rapport « contact » toutes les 1/HZ s, calé sur une horloge (90 s au plus)
        if pose && Instant::now() >= prochain {
            if pose_depuis.elapsed() > Duration::from_secs(90) {
                pose = false;
                let _ = hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, pos(x), pos(y), None).await;
            } else if let Err(e) = hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, pos(x), pos(y), None).await {
                if coupure(&e) {
                    break;
                }
            }
            prochain += Duration::from_secs_f64(1.0 / HZ);
            if prochain < Instant::now() {
                prochain = Instant::now();
            }
        }
        if file.is_empty() {
            continue;
        }
        let o = file.remove(0);
        let r: std::result::Result<(), idevice::IdeviceError> = async {
            match o {
                Ordre::Poser(nx, ny) => {
                    if pose {
                        hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, pos(x), pos(y), None).await?;
                    }
                    (x, y, pose) = (nx, ny, true);
                    pose_depuis = Instant::now();
                    hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, pos(x), pos(y), None).await?;
                    prochain = Instant::now() + Duration::from_secs_f64(1.0 / HZ);
                }
                Ordre::Bouger(nx, ny) => (x, y) = (nx, ny),
                Ordre::Lever(p) => {
                    if let Some((nx, ny)) = p {
                        (x, y) = (nx, ny);
                    }
                    if pose {
                        pose = false;
                        hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, pos(x), pos(y), None).await?;
                    }
                }
                Ordre::Glisser { x1, y1, x2, y2, ms } => {
                    let n = ((ms as f64 / 1000.0 * HZ) as usize).max(2);
                    hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, pos(x1), pos(y1), None).await?;
                    let debut = Instant::now();
                    for i in 1..=n {
                        let f = i as f64 / n as f64;
                        (x, y) = (x1 + (x2 - x1) * f, y1 + (y2 - y1) * f);
                        let cible = debut + Duration::from_secs_f64(ms as f64 / 1000.0 * f);
                        tokio::time::sleep_until(cible.into()).await;
                        hid.send_touchscreen(TOUCHSCREEN_STATE_CONTACT, pos(x), pos(y), None).await?;
                    }
                    hid.send_touchscreen(TOUCHSCREEN_STATE_RELEASE, pos(x), pos(y), None).await?;
                    pose = false;
                }
                Ordre::Taper(texte, rep) => {
                    let mut ignores = String::new();
                    for c in texte.chars() {
                        let Some(&(code, maj)) = touches.get(&c) else {
                            ignores.push(c);
                            continue;
                        };
                        // la majuscule doit être vue seule avant d'être combinée ; une touche relâchée reste vue 20 ms
                        if maj {
                            clavier(&mut hid, &[MAJ]).await?;
                            pause(15).await;
                            clavier(&mut hid, &[MAJ, code]).await?;
                            pause(20).await;
                            clavier(&mut hid, &[MAJ]).await?;
                            pause(10).await;
                        } else {
                            clavier(&mut hid, &[code]).await?;
                            pause(20).await;
                        }
                        clavier(&mut hid, &[]).await?;
                        pause(20).await;
                    }
                    let _ = rep.send(Ok(ignores));
                }
                Ordre::Code(code) => {
                    // « \u{8} » devant : un code tapé trop tôt a pu laisser des chiffres dans le champ
                    let code = match code.strip_prefix('\u{8}') {
                        Some(reste) => {
                            for _ in 0..8 {
                                clavier(&mut hid, &[0x2A]).await?;
                                pause(20).await;
                                clavier(&mut hid, &[]).await?;
                                pause(20).await;
                            }
                            reste.to_owned()
                        }
                        None => code,
                    };
                    if code.chars().all(|c| c.is_ascii_digit()) {
                        // pavé numérique : des chiffres quelle que soit la disposition réglée sur l'iPhone
                        for c in code.chars() {
                            let d = c.to_digit(10).unwrap() as u8;
                            clavier(&mut hid, &[if d == 0 { 0x62 } else { 0x58 + d }]).await?;
                            pause(30).await;
                            clavier(&mut hid, &[]).await?;
                            pause(50).await;
                        }
                    } else {
                        for c in code.chars().chain(std::iter::once('\n')) {
                            if let Some(&(k, maj)) = touches.get(&c) {
                                let tenues: Vec<u8> = if maj { vec![MAJ, k] } else { vec![k] };
                                clavier(&mut hid, &tenues).await?;
                                pause(30).await;
                                clavier(&mut hid, &[]).await?;
                                pause(40).await;
                            }
                        }
                    }
                }
                Ordre::Bouton(nom, rep) => {
                    let r = bouton(&mut s, &mut hid, &nom).await;
                    let erreur = r.as_ref().err().map(coupure).unwrap_or(false);
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                    if erreur {
                        return Err(idevice::IdeviceError::UnexpectedResponse("connexion coupée".into()));
                    }
                }
                Ordre::App(bundle, rep) => {
                    let r = async {
                        if s.apps.is_none() {
                            s.apps = Some(connecter_apps(&mut s.t).await?);
                        }
                        s.apps.as_mut().unwrap().launch_application(bundle, &[], false, false, None, None, None).await.map(|_| ())
                    }
                    .await;
                    if r.is_err() {
                        s.apps = None;
                    }
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                }
                Ordre::AppEnFond(bundle) => match connecter_apps(&mut s.t).await {
                    Ok(mut apps) => {
                        tokio::spawn(async move {
                            let _ = tokio::time::timeout(Duration::from_secs(15), apps.launch_application(bundle, &[], false, false, None, None, None)).await;
                        });
                    }
                    Err(e) => eprintln!("[doigt] ouverture de {bundle} : {e}"),
                },
                Ordre::Url(bundle, url, rep) => {
                    let r = async {
                        if s.apps.is_none() {
                            s.apps = Some(connecter_apps(&mut s.t).await?);
                        }
                        // iPhone verrouillé : la réponse attend le déverrouillage (invite « Ouvrir … avec Touch ID /
                        // Utiliser le code »). Pas plus de 5 s : la boucle doit rester libre pour taper ce code.
                        match tokio::time::timeout(Duration::from_secs(5), s.apps.as_mut().unwrap().launch_application_url(bundle, url)).await {
                            Ok(r) => r.map(|_| ()),
                            Err(_) => {
                                s.apps = None;
                                Ok(())
                            }
                        }
                    }
                    .await;
                    if r.is_err() {
                        s.apps = None;
                    }
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                }
                Ordre::FermerApp(bundle, rep) => {
                    let r = async {
                        if s.apps.is_none() {
                            s.apps = Some(connecter_apps(&mut s.t).await?);
                        }
                        let a = s.apps.as_mut().unwrap();
                        // les processus dont l'exécutable est dans le paquet de l'app (chemin donné par l'appelant)
                        let mut n = 0;
                        let procs = a.list_processes().await?;
                        for p in procs {
                            let url = p.executable_url.as_ref().map(|u| u.relative.clone()).unwrap_or_default();
                            if crate::outils::dans_le_paquet(&bundle, &url) {
                                a.send_signal(p.pid, 9).await?;
                                n += 1;
                            }
                        }
                        Ok::<_, idevice::IdeviceError>(n)
                    }
                    .await;
                    if r.is_err() {
                        s.apps = None;
                    }
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                }
                Ordre::PresseLire(rep) => {
                    let r = async {
                        if s.presse.is_none() {
                            s.presse = Some(connecter_presse(&mut s.t).await?);
                        }
                        let p = s.presse.as_mut().unwrap().get(idevice::services::core_device::GENERAL_PASTEBOARD).await?;
                        Ok::<_, idevice::IdeviceError>(texte_presse(&p))
                    }
                    .await;
                    if r.is_err() {
                        s.presse = None;
                    }
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                }
                Ordre::PresseEcrire(texte, rep) => {
                    let r = async {
                        if s.presse.is_none() {
                            s.presse = Some(connecter_presse(&mut s.t).await?);
                        }
                        s.presse.as_mut().unwrap().set_text(&texte, idevice::services::core_device::GENERAL_PASTEBOARD).await
                    }
                    .await;
                    if r.is_err() {
                        s.presse = None;
                    }
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                }
                Ordre::Position(p, rep) => {
                    if p.is_none() && s.lieu.is_none() {
                        let _ = rep.send(Ok(())); // aucune simulation en cours
                    } else {
                        if s.lieu.as_ref().is_none_or(|l| l.is_closed()) {
                            match connecter_instruments(&mut s.t).await {
                                Ok(c) => {
                                    let (tx, rx) = mpsc::unbounded_channel();
                                    tokio::spawn(garder_lieu(c, rx));
                                    s.lieu = Some(tx);
                                }
                                Err(e) => {
                                    let _ = rep.send(Err(anyhow!("instruments : {e}")));
                                    return Ok(());
                                }
                            }
                        }
                        if let Some(l) = &s.lieu
                            && let Err(mpsc::error::SendError((_, rep))) = l.send((p, rep))
                        {
                            let _ = rep.send(Err(anyhow!("simulation de position arrêtée")));
                        }
                        if p.is_none() {
                            s.lieu = None; // la tâche efface la simulation puis se ferme
                        }
                    }
                }
                Ordre::Tourner(sens, rep) => {
                    let r = async {
                        if s.rotation.is_none() {
                            s.rotation = Some(connecter_rotation(&mut s.t).await?);
                        }
                        let d = if sens == "gauche" { RotationDirection::Left } else { RotationDirection::Right };
                        s.rotation.as_mut().unwrap().rotate(d).await.map(|e| format!("{e:?}"))
                    }
                    .await;
                    if r.is_err() {
                        s.rotation = None;
                    }
                    let _ = rep.send(r.map_err(|e| anyhow!("{e}")));
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            eprintln!("[doigt] erreur : {e}");
            // connexion à l'iPhone coupée (débranché puis rebranché) : ce doigt ne servira plus, la session en refait un
            if coupure(&e) {
                break;
            }
        }
    }
}

type Lieu = (Option<(f64, f64)>, Reponse<()>);

/// Garde la simulation de position ouverte tant qu'elle sert : (lat, lon) la déplace, None l'efface et ferme.
async fn garder_lieu(mut instruments: RemoteServerClient<Rw>, mut rx: mpsc::UnboundedReceiver<Lieu>) {
    let mut sim = match LocationSimulationClient::new(&mut instruments).await {
        Ok(s) => s,
        Err(e) => {
            if let Some((_, rep)) = rx.recv().await {
                let _ = rep.send(Err(anyhow!("simulation de position : {e}")));
            }
            return;
        }
    };
    while let Some((p, rep)) = rx.recv().await {
        let r = match p {
            Some((lat, lon)) => sim.set(lat, lon).await,
            None => sim.clear().await,
        };
        let fin = p.is_none() || r.as_ref().is_err_and(coupure);
        let _ = rep.send(r.map_err(|e| anyhow!("simulation de position : {e}")));
        if fin {
            return;
        }
    }
}

fn texte_presse(p: &idevice::services::core_device::PasteboardSnapshot) -> String {
    use idevice::services::core_device::PasteboardPayload;
    // le premier élément qui a du texte en ligne (UTF-8)
    p.items
        .iter()
        .flat_map(|i| i.data.iter())
        .filter(|e| e.uti.contains("text") || e.uti.contains("utf8"))
        .find_map(|e| match &e.payload {
            PasteboardPayload::Inline(o) => String::from_utf8(o.clone()).ok(),
            _ => None,
        })
        .unwrap_or_default()
}

async fn pause(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

/// Un rapport de clavier : l'ensemble des touches tenues (39 octets : identifiant, 240 bits, horodatage)
async fn clavier(hid: &mut UniversalHidServiceClient<Box<dyn ReadWrite>>, tenues: &[u8]) -> std::result::Result<(), idevice::IdeviceError> {
    let mut r = vec![0u8; 39];
    r[0] = 0x01;
    for &u in tenues {
        if u < 240 {
            r[1 + (u as usize / 8)] |= 1 << (u % 8);
        }
    }
    let ts = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() as u64) & ((1 << 48) - 1);
    r[31..37].copy_from_slice(&ts.to_le_bytes()[..6]);
    hid.send_report(CLAVIER, r).await
}

/// page d'usage, code, durée d'appui (s). Bouton latéral : 0,25 s (0,1 s ignoré par iOS 27, 0,5 s ouvre Siri).
fn boutons(nom: &str) -> Option<(u64, u64, u64)> {
    Some(match nom {
        "accueil" => (0x0C, 0x40, 50),
        "verrouiller" => (0x0C, 0x30, 250),
        "volumeUp" => (0x0C, 0xE9, 50),
        "volumeDown" => (0x0C, 0xEA, 50),
        _ => return None,
    })
}

async fn bouton(s: &mut Services, hid: &mut UniversalHidServiceClient<Box<dyn ReadWrite>>, nom: &str) -> std::result::Result<(), idevice::IdeviceError> {
    if let Some(lettre) = nom.strip_prefix("cmd+") {
        // Cmd + une lettre (Cmd+A pour tout sélectionner) au clavier HID
        let c = lettre.chars().next().unwrap_or('a').to_ascii_lowercase();
        let code = 0x04 + (c as u8).saturating_sub(b'a');
        clavier(hid, &[CMD]).await?;
        pause(30).await;
        clavier(hid, &[CMD, code]).await?;
        pause(50).await;
        clavier(hid, &[CMD]).await?;
        pause(30).await;
        return clavier(hid, &[]).await;
    }
    let Some((page, code, duree)) = boutons(nom) else {
        return Err(idevice::IdeviceError::UnexpectedResponse(format!("bouton inconnu : {nom}")));
    };
    if s.boutons.is_none() {
        s.boutons = Some(connecter_boutons(&mut s.t).await?);
    }
    let b = s.boutons.as_mut().unwrap();
    let r = async {
        b.send_button(page, code, ButtonState::Down).await?;
        pause(duree).await;
        b.send_button(page, code, ButtonState::Up).await
    }
    .await;
    if r.is_err() {
        // relâché par une connexion neuve : un bouton latéral resté « appuyé » ouvre Siri, puis l'écran d'extinction
        s.boutons = None;
        if let Ok(mut b) = connecter_boutons(&mut s.t).await {
            if b.send_button(page, code, ButtonState::Up).await.is_ok() {
                s.boutons = Some(b);
            }
        }
    }
    r
}

/// caractère → (touche HID, majuscule). Le HID envoie des POSITIONS de touches : c'est la disposition réglée sur
/// l'iPhone qui en fait des caractères (AZERTY Apple relevé sur la ferme).
pub fn table(azerty: bool) -> HashMap<char, (u8, bool)> {
    let mut t = HashMap::new();
    for (i, c) in ('a'..='z').enumerate() {
        t.insert(c, (0x04 + i as u8, false));
    }
    for (i, c) in "1234567890".chars().enumerate() {
        t.insert(c, (0x1E + i as u8, azerty));
    }
    for (c, k) in [(' ', 0x2C), ('\n', 0x28), ('\t', 0x2B), ('\u{8}', 0x2A), ('\u{1b}', 0x29), ('\u{7f}', 0x4C),
                   ('\u{1c}', 0x50), ('\u{1d}', 0x4F), ('\u{1e}', 0x52), ('\u{1f}', 0x51)] {
        t.insert(c, (k, false));
    }
    let lettre = |c: char| 0x04 + (c as u8 - b'a');
    if azerty {
        for (c, k, m) in [
            ('a', lettre('q'), false), ('z', lettre('w'), false), ('q', lettre('a'), false), ('w', lettre('z'), false),
            ('m', 0x33, false), (',', lettre('m'), false), ('?', lettre('m'), true), (';', 0x36, false), ('.', 0x36, true),
            (':', 0x37, false), ('/', 0x37, true), ('=', 0x38, false), ('+', 0x38, true),
            ('&', 0x1E, false), ('é', 0x1F, false), ('"', 0x20, false), ('\'', 0x21, false), ('(', 0x22, false),
            ('§', 0x23, false), ('è', 0x24, false), ('!', 0x25, false), ('ç', 0x26, false), ('à', 0x27, false),
            (')', 0x2D, false), ('-', 0x2E, false), ('_', 0x2E, true), ('^', 0x2F, false), ('$', 0x30, false),
            ('*', 0x31, false), ('<', 0x35, false), ('>', 0x35, true), ('ù', 0x34, false), ('%', 0x34, true),
            ('@', 0x64, false), ('#', 0x64, true),
        ] {
            t.insert(c, (k, m));
        }
    } else {
        for (c, k, m) in [
            ('-', 0x2D, false), ('_', 0x2D, true), ('=', 0x2E, false), ('+', 0x2E, true), (';', 0x33, false), (':', 0x33, true),
            ('\'', 0x34, false), ('"', 0x34, true), (',', 0x36, false), ('.', 0x37, false), ('/', 0x38, false), ('?', 0x38, true),
            ('!', 0x1E, true), ('@', 0x1F, true), ('#', 0x20, true), ('$', 0x21, true), ('%', 0x22, true),
            ('&', 0x24, true), ('*', 0x25, true), ('(', 0x26, true), (')', 0x27, true),
        ] {
            t.insert(c, (k, m));
        }
    }
    for c in 'a'..='z' {
        let (k, _) = t[&c];
        t.insert(c.to_ascii_uppercase(), (k, true));
    }
    t
}

#[cfg(test)]
mod tests {
    #[test]
    fn azerty_comme_le_python() {
        let t = super::table(true);
        assert_eq!(t[&'a'], (0x14, false)); // KEY_Q
        assert_eq!(t[&'A'], (0x14, true));
        assert_eq!(t[&'m'], (0x33, false)); // KEY_SEMICOLON
        assert_eq!(t[&'1'], (0x1E, true)); // chiffres en majuscule sur la rangée du haut
        assert_eq!(t[&'@'], (0x64, false));
        let q = super::table(false);
        assert_eq!(q[&'a'], (0x04, false));
        assert_eq!(q[&'!'], (0x1E, true));
    }
}

//! La session d'un iPhone : vidéo (H.264 de WDA, HEVC du DisplayService de CoreDevice, ou captures CoreDevice),
//! doigt HID, déverrouillage par le code, son à la demande, surveillance (WDA quitté ou mort → relancé, doigt
//! perdu → refait) et page web. Mêmes options et même API HTTP que `ios_scrcpy.py` (modes wda --h264,
//! coredevice et captures) : la ferme et l'app ne voient pas la différence.
//!
//! Comme la session Python, WDA n'est lancé hors du mode wda qu'avec --avec-wda, APRÈS la première image.

use crate::captures::{self, Ecran};
use crate::coredevice;
use crate::diffusion::{Demande, Diffuseur};
use crate::doigt::{self, Doigt, Ordre};
use crate::son::Son;
use crate::video;
use crate::wda::Wda;
use anyhow::{Context, Result, anyhow, bail};
use idevice::provider::IdeviceProvider;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Installation du raccourci en cours (une à la fois par session), et son dernier résultat (réussi, texte)
/// Images par seconde quand seules des cartes de la flotte (aperçus) regardent l'iPhone : 20, la qualité « Moyenne »
/// d'Octo, qui tient des dizaines de tuiles en direct.
const IPS_CARTE: u32 = 20;
static RACCOURCI_EN_COURS: AtomicBool = AtomicBool::new(false);
static RACCOURCI_FIN: std::sync::Mutex<Option<(bool, String)>> = std::sync::Mutex::new(None);
/// Profil Wi-Fi de la ferme en cours de pose, et le dernier résultat (réussi, texte)
static WIFI_EN_COURS: AtomicBool = AtomicBool::new(false);
static WIFI_FIN: std::sync::Mutex<Option<(bool, String)>> = std::sync::Mutex::new(None);
/// La pose du Wi-Fi a déverrouillé l'iPhone : il est reverrouillé à la fin
static WIFI_DEVERROUILLE: AtomicBool = AtomicBool::new(false);
/// Où en est la pose du Wi-Fi (dernière ligne « wifi : » du journal), pour le suivi dans l'app.
static WIFI_ETAPE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
fn etape_wifi(texte: &str) {
    journal(&format!("wifi : {texte}"));
    *WIFI_ETAPE.lock().unwrap() = texte.to_owned();
}
use std::time::{Duration, Instant};

/// Comme argparse dans la session Python : une option répétée prend sa dernière valeur (la ferme ajoute toujours
/// un --video après les options de la ferme et du téléphone).
#[derive(clap::Args, Debug, Clone)]
#[command(args_override_self = true)]
pub struct Options {
    /// UDID de l'iPhone
    #[arg(short = 'u', long)]
    pub udid: String,
    /// aucune fenêtre (toujours le cas ici : la session sert sa page)
    #[arg(long)]
    pub sans_fenetre: bool,
    /// 0.0.0.0 pour ouvrir l'écran au réseau (jeton exigé)
    #[arg(long, default_value = "127.0.0.1")]
    pub ecoute: String,
    /// port de la page (0 = libre au hasard)
    #[arg(long, default_value_t = 0)]
    pub port: u16,
    #[arg(long)]
    pub jeton: Option<String>,
    /// page ouverte sans jeton (réseau de confiance)
    #[arg(long)]
    pub sans_jeton: bool,
    /// second jeton, pour l'équipe : ni volume de l'iPhone, ni redémarrage, ni mode maître, ni réglages de ferme
    #[arg(long, value_name = "JETON")]
    pub jeton_equipe: Option<String>,
    /// mode maître : rejouer ce qui est fait ici sur ces sessions (hote:port,hote:port)
    #[arg(long, value_name = "ADRESSES")]
    pub suiveurs: Option<String>,
    /// WDA signé, installé tout seul s'il manque sur l'iPhone (sinon $IOS_SCRCPY_WDA_IPA,
    /// ~/.config/ios-scrcpy/wda.ipa ou ~/.local/share/scx/wda.ipa)
    #[arg(long, value_name = "FICHIER.ipa")]
    pub ipa_wda: Option<String>,
    /// mettre ces photos et vidéos (ou le contenu de ces dossiers) dans la pellicule par WDA, puis quitter
    #[arg(long, value_name = "FICHIER_OU_DOSSIER", num_args = 1..)]
    pub importer: Vec<String>,
    /// app dont on ouvre le dossier pour les fichiers déposés sur la page (sinon l'espace média partagé)
    #[arg(long, value_name = "BUNDLE")]
    pub vers: Option<String>,
    /// wda (H.264 de WDA), coredevice (HEVC du service d'affichage, iOS 27+) ou captures (PNG, ~1 i/s) ;
    /// quicktime reste dans ios_scrcpy.py
    #[arg(long, default_value = "wda")]
    pub video: String,
    /// lancer WDA en plus de la vidéo coredevice ou captures (arbre des éléments)
    #[arg(long)]
    pub avec_wda: bool,
    /// vidéo H.264 encodée par l'iPhone (WDA du fork) au lieu du MJPEG de WDA
    #[arg(long)]
    pub h264: bool,
    /// app WDA à lancer (sinon la première installée)
    #[arg(long)]
    pub bundle: Option<String>,
    #[arg(long, default_value_t = 60)]
    pub ips: u32,
    #[arg(long, default_value_t = 2)]
    pub ips_cache: u32,
    #[arg(short = 'q', long, default_value_t = 60)]
    pub qualite: u32,
    #[arg(long)]
    pub echelle: Option<u32>,
    #[arg(long)]
    pub echelle_cache: Option<u32>,
    #[arg(long)]
    pub debit: Option<f64>,
    #[arg(long)]
    pub debit_cache: Option<f64>,
    #[arg(long, default_value = "azerty")]
    pub clavier: String,
    #[arg(long)]
    pub titre: Option<String>,
    #[arg(short = 'n', long)]
    pub lecture_seule: bool,
    /// garder WDA en vie à la fin (relance d'instance rapide)
    #[arg(long)]
    pub garder_wda: bool,
    #[arg(long)]
    pub verrouiller_a_la_fin: bool,
    /// image développeur à monter si aucune ne l'est
    #[arg(long, default_value = "~/.local/share/scx/ddi")]
    pub images: String,
    // Options de la session Python sans objet ici (redirections de ports, tunnel go-ios) : acceptées, ignorées.
    #[arg(long, hide = true)]
    pub port_wda: Option<u16>,
    #[arg(long, hide = true)]
    pub port_video: Option<u16>,
    #[arg(long, hide = true)]
    pub tunnel_port: Option<u16>,
    #[arg(long, hide = true)]
    pub tunnel: Option<String>,
    /// coredevice : une image clef forcée par seconde pendant les mouvements dans la session Python ; ici,
    /// l'image clef n'est redemandée que sur perte (ça bloquait l'encodeur)
    #[arg(long, hide = true)]
    pub motion_idr: bool,
}

pub fn journal(texte: &str) {
    println!("[{}] {texte}", chrono_heure());
}

fn chrono_heure() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    // heure locale approximative suffit pour un journal : on laisse le fuseau au système via `date` si besoin
    let (h, m, sec) = ((s / 3600) % 24, (s / 60) % 60, s % 60);
    format!("{h:02}:{m:02}:{sec:02}Z")
}

pub fn dossier_config() -> PathBuf {
    let maison = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    PathBuf::from(maison).join(".config").join("ios-scrcpy")
}

pub(crate) fn chemin_maison(c: &str) -> PathBuf {
    match c.strip_prefix("~/") {
        Some(r) => PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default()).join(r),
        None => PathBuf::from(c),
    }
}

/// Le code de l'iPhone : IPHONE_CODE, sinon le fichier IPHONE_CODE_FICHIER relu à chaque fois (un code enregistré
/// depuis l'app après le démarrage sert tout de suite). Jamais écrit dans un journal.
/// Réglages › Général › VPN et gestion de l'appareil (profils), ouvert par URL
/// Sans nouvelle du journal de l'iPhone : WDA répond d'ordinaire en 1 à 6 s, le code est tapé passé ce délai.
const INVITE_CODE: Duration = Duration::from_secs(8);
/// Le même délai quand le journal de l'iPhone se lit : il dira lui-même quand iOS demande le code (invite.rs).
const INVITE_JOURNAL: Duration = Duration::from_secs(25);
const PROFILS: &str = "prefs:root=General&path=ManagedConfigurationList";
/// Réglages › Développement (« Activer l'automatisation de l'IU »)

pub fn code_iphone() -> String {
    let code = std::env::var("IPHONE_CODE").unwrap_or_default();
    if !code.is_empty() {
        return code;
    }
    std::env::var("IPHONE_CODE_FICHIER").ok().and_then(|f| std::fs::read_to_string(f).ok()).map(|c| c.trim().to_owned()).unwrap_or_default()
}

/// Ce qu'une page ouverte a dit d'elle : affichée ou non, carte de la flotte ou page en grand, et quand.
#[derive(Clone, Copy)]
struct PageVue {
    vue: bool,
    carte: bool,
    a: Instant,
}

/// Une page affichée le redit toutes les 20 s : sans nouvelles depuis ce délai, elle est partie sans prévenir
/// (app tuée, Mac endormi) et ne garde plus l'iPhone ouvert.
const PAGE_PERDUE: Duration = Duration::from_secs(70);

/// (regardé en grand, cartes affichées) : une page connectée mais cachée, ou une carte hors de la fenêtre, ne
/// regarde rien ; comptée comme un spectateur, elle gardait l'iPhone déverrouillé sans fin (2026-12-15).
/// `flux` : (regardé en grand, cartes, connexions) d'après les seules connexions, pour les clients qui ne disent
/// pas s'ils sont affichés.
fn regards(pages: &HashMap<String, PageVue>, flux: (bool, usize, usize)) -> (bool, usize) {
    let (grand, cartes, total) = flux;
    if total == 0 {
        return (false, 0);
    }
    if pages.is_empty() {
        return (grand, cartes);
    }
    let vues = || pages.values().filter(|p| p.vue && p.a.elapsed() < PAGE_PERDUE);
    (vues().any(|p| !p.carte) || (grand && total > pages.len()), vues().filter(|p| p.carte).count())
}

pub struct Session {
    pub o: Options,
    pub iphone: scx_device::Iphone,
    pub provider: Arc<dyn IdeviceProvider>,
    pub wda: Wda,
    pub diffuseur: Arc<Diffuseur>,
    doigt: Mutex<Option<Doigt>>,
    pub titre: String,
    pub echelle: u32,
    dernier_code: Mutex<Option<Instant>>,
    /// iOS 27 et plus : les touches du code sont invisibles pour WDA (5 s perdues à les chercher)
    touches_invisibles: AtomicBool,
    /// iPhone à bouton home (Touch ID : SE, 8 et avant) : le code passe par « Utiliser le code »
    bouton_home: AtomicBool,
    /// iOS a demandé Touch ID pour WDA pendant cette session : on ne le relance plus (empreinte.rs)
    touch_id: AtomicBool,
    wda_vu: Mutex<(Option<Instant>, bool)>,
    pub derniere_activite: Mutex<Option<Instant>>,
    pub toucher: Arc<crate::toucher::Toucher>,
    /// page → (vue, carte de la flotte)
    pages_vues: Mutex<HashMap<String, PageVue>>,
    pleine: AtomicBool,
    /// seules des cartes de la flotte regardent : cadence réduite (IPS_CARTE)
    cartes_seules: AtomicBool,
    runner: tokio::sync::Mutex<Option<idevice::services::dvt::xctest::WdaBridgedRunHandle>>,
    /// l'iPhone a coupé la connexion vidéo : WDA mort, la surveillance relance sans attendre
    pub wda_douteux: Arc<AtomicBool>,
    /// travaux longs en cours dans WDA (import dans Photos, réglages de ferme) : WDA peut se taire longtemps
    /// (invite d'accès à Photos), la surveillance ne doit pas le relancer en plein travail
    occupe: std::sync::atomic::AtomicU32,
    relance: tokio::sync::Mutex<()>,
    pub jeton: Option<String>,
    pub jeton_equipe: Option<String>,
    activite: Mutex<Value>,
    pub maitre: crate::maitre::Maitre,
    /// l'iPhone redémarre : la raison affichée par /sante (None hors redémarrage)
    pub redemarrage: Mutex<Option<String>>,
    /// port de la page, repris tel quel quand la session repart après un redémarrage de l'iPhone
    pub port: std::sync::atomic::AtomicU16,
    /// cadences réglées en direct (/cadence)
    pub ips: std::sync::atomic::AtomicU32,
    pub ips_cache: std::sync::atomic::AtomicU32,
    /// WDA lancé (mode wda, ou --avec-wda une fois la première image arrivée)
    wda_actif: AtomicBool,
    /// captures CoreDevice (mode captures, et captures de la page quand WDA ne filme pas)
    pub ecran: Arc<Ecran>,
    pub son: Arc<Son>,
    /// une session média CoreDevice a été ouverte (vidéo ou son) : à arrêter en partant
    pub media_ouvert: AtomicBool,
    /// le code a été tapé pour lancer WDA : c'est la session qui a ouvert l'iPhone (la ferme le reverrouille)
    pub code_au_depart: Arc<AtomicBool>,
    /// mode vidéo du moment (--video au départ, puis bascules à chaud)
    video: Mutex<String>,
    /// la tâche de la source vidéo, remplacée à chaque bascule
    source: Mutex<Option<tokio::task::JoinHandle<()>>>,
    bascule: tokio::sync::Mutex<()>,
}

/// Les modes vidéo que la session Rust sait faire (et donc basculer à chaud).
pub const MODES: [&str; 3] = ["wda", "coredevice", "captures"];

pub fn nom_mode(m: &str) -> &str {
    match m {
        "wda" => "WDA",
        "coredevice" => "CoreDevice",
        "captures" => "Captures",
        "quicktime" => "QuickTime",
        autre => autre,
    }
}

impl Session {
    /// WDA filme (mode wda)
    pub fn video_wda(&self) -> bool {
        *self.video.lock().unwrap() == "wda"
    }

    /// Le mode vidéo du moment.
    pub fn video(&self) -> String {
        self.video.lock().unwrap().clone()
    }

    /// Branche la source vidéo du mode `mode` sur le diffuseur (au départ, ou après une bascule).
    async fn brancher_source(self: &Arc<Self>, mode: &str, demandes: tokio::sync::mpsc::UnboundedReceiver<Demande>) {
        let mut en_plus = serde_json::Map::new();
        en_plus.insert("mode".into(), json!(mode));
        // CoreDevice filme parfois avec des bandes : la page les retire seule (« auto »)
        en_plus.insert("rogner".into(), json!(if mode == "coredevice" { "auto" } else { "non" }));
        self.diffuseur.regler_en_plus(en_plus);
        let (provider, diffuseur, o) = (self.provider.clone(), self.diffuseur.clone(), &self.o);
        let tache = match mode {
            "wda" => {
                if let Err(e) = self.wda.reglages_video(self.cadence_du_moment(), o.qualite, self.echelle).await {
                    self.wda_douteux.store(true, Ordering::Relaxed);
                    journal(&format!("réglages vidéo de WDA refusés ({e:#}) : la surveillance de WDA prend le relais"));
                }
                let reglages = video::Reglages {
                    debit: (o.debit.unwrap_or(6.0) * 1e6) as u64,
                    echelle: self.echelle,
                    debit_vignette: (o.debit_cache.or(o.debit).unwrap_or(6.0) * 1e6) as u64,
                    echelle_vignette: o.echelle_cache.unwrap_or(self.echelle),
                };
                // H.264 du fork, ou MJPEG si demandé ou si le WDA n'est pas le fork
                tokio::spawn(video::source_wda(provider, diffuseur, demandes, reglages, o.h264, self.wda_douteux.clone(), |t| journal(&t)))
            }
            "coredevice" => {
                // le son d'abord, sur le même identifiant : la vidéo seule est servie en client de second rang
                self.son.rendre_permanent(true);
                self.media_ouvert.store(true, Ordering::Relaxed);
                self.son.demarrer();
                if !self.son.attendre_ouverture(Duration::from_secs(8)).await {
                    journal("son CoreDevice pas ouvert : la vidéo part seule");
                }
                tokio::spawn(coredevice::source(self.clone(), provider, diffuseur, demandes, self.son.session, |t| journal(&t)))
            }
            _ => {
                // une capture prend ~1 s : la cadence par défaut (60) n'a pas de sens ici
                let ips = if o.ips == 60 { 1 } else { o.ips };
                tokio::spawn(captures::source(self.ecran.clone(), diffuseur, demandes, ips as f64, |t| journal(&t)))
            }
        };
        *self.source.lock().unwrap() = Some(tache);
    }

    /// Raccourci « ios-scrcpy » : un iPhone endormi est déverrouillé avec son code (iOS le demande avant d'ouvrir
    /// Raccourcis), puis rendormi. Un iPhone allumé est laissé tel quel. 45 s au plus en tout.
    pub async fn raccourci(&self, commande: &str) -> Result<serde_json::Value> {
        let d = self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
        let dormait = if self.wda_actif() { self.wda.ecran_eteint().await } else { self.ecran_eteint_coredevice().await == Some(true) };
        if dormait {
            if code_iphone().is_empty() {
                bail!("l'iPhone est verrouillé et son code n'est pas connu de la ferme : déverrouille-le d'abord");
            }
            self.bouton("deverrouiller").await?;
            tokio::time::sleep(Duration::from_millis(1200)).await;
        }
        let r = tokio::time::timeout(Duration::from_secs(45), crate::raccourci::executer(&self.iphone, &d, commande))
            .await
            .unwrap_or_else(|_| Err(anyhow!("le raccourci n'a pas répondu en 45 s")));
        if dormait {
            let _ = self.rendormir().await;
        }
        r
    }

    /// WDA lancé s'il ne tourne pas (modes coredevice et captures) : lecture de la connectivité, arbre…
    pub async fn assurer_wda(self: &Arc<Self>) -> Result<()> {
        let _b = self.bascule.lock().await;
        if self.wda_actif() && self.wda.pret(Duration::from_secs(3)).await {
            return Ok(());
        }
        let _occupe = self.occuper();
        // un iPhone verrouillé demande son code pour lancer WDA : tapé par la session, puis l'iPhone est
        // reverrouillé (une lecture ne doit pas le laisser ouvert)
        // (seulement s'il dormait : écran éteint avant, vu par la capture CoreDevice ; un iPhone en main reste ouvert)
        let dormait = self.ecran_eteint_coredevice().await == Some(true);
        let deja_tape = self.code_au_depart.swap(false, Ordering::Relaxed);
        let r = self.demarrer_wda().await;
        let tape = self.code_au_depart.swap(deja_tape, Ordering::Relaxed);
        r?;
        self.wda_actif.store(true, Ordering::Relaxed);
        if let Err(e) = self.refaire_doigt().await {
            journal(&format!("doigt HID après WDA : {e:#}"));
        }
        if tape && dormait {
            journal("WDA lancé à la demande avec le code : iPhone reverrouillé");
            if let Err(e) = self.rendormir().await {
                journal(&format!("reverrouillage après WDA : {e:#}"));
            }
        }
        Ok(())
    }

    /// Change la vidéo sans arrêter la session : l'iPhone, le doigt et WDA restent ; seule la source change.
    /// Ce qu'il faut au nouveau mode (WDA lancé, service d'affichage vérifié) est prêt avant de couper l'ancien.
    pub async fn changer_video(self: &Arc<Self>, mode: &str) -> Result<String> {
        if !MODES.contains(&mode) {
            bail!("la session Rust bascule entre wda, coredevice et captures ; « {mode} » demande de relancer la session");
        }
        let _b = self.bascule.lock().await;
        let avant = self.video();
        if avant == mode {
            return Ok(format!("déjà en {}", nom_mode(mode)));
        }
        journal(&format!("bascule vidéo : {} → {}", nom_mode(&avant), nom_mode(mode)));
        match mode {
            "coredevice" => coredevice::verifier(&*self.provider).await?,
            "wda" if !self.wda_actif() => {
                let _occupe = self.occuper();
                self.touch_id.store(false, Ordering::Relaxed); // demandé à la main : le doigt peut être là
                self.demarrer_wda().await?;
                self.wda_actif.store(true, Ordering::Relaxed);
                if let Err(e) = self.refaire_doigt().await {
                    journal(&format!("doigt HID après WDA : {e:#}"));
                }
            }
            _ => {}
        }
        // l'ancienne source voit son canal fermé (CoreDevice ferme sa session proprement) ; sinon arrêtée
        let demandes = self.diffuseur.nouvelles_demandes();
        let ancienne = self.source.lock().unwrap().take();
        if let Some(mut t) = ancienne
            && tokio::time::timeout(Duration::from_secs(3), &mut t).await.is_err()
        {
            t.abort();
        }
        if avant == "wda" {
            let _ = self.wda.reglages_video(10, 25, 100).await; // WDA n'encode plus pour rien
        }
        if avant == "coredevice" {
            self.son.rendre_permanent(false); // le son repasse à la demande
        }
        *self.video.lock().unwrap() = mode.to_owned();
        self.brancher_source(mode, demandes).await;
        self.diffuseur.demander(Demande::Clef);
        Ok(format!("Changement de flux : {} → {}", nom_mode(&avant), nom_mode(mode)))
    }

    /// WDA tourne (mode wda, ou --avec-wda)
    pub fn wda_actif(&self) -> bool {
        self.wda_actif.load(Ordering::Relaxed)
    }

    /// --avec-wda hors mode wda : comme la session Python, WDA part après la première image (au plus 10 s
    /// d'attente) pour ne pas gêner le démarrage de la vidéo, puis le doigt est refait (XCTest reprend le
    /// digitizer en démarrant).
    async fn wda_apres_premiere_image(self: Arc<Self>) {
        let debut = Instant::now();
        while self.diffuseur.age_image().is_none() && debut.elapsed() < Duration::from_secs(10) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        match self.demarrer_wda().await {
            Ok(()) => {
                self.wda_actif.store(true, Ordering::Relaxed);
                if let Err(e) = self.refaire_doigt().await {
                    journal(&format!("doigt HID après WDA : {e:#}"));
                }
                journal("WDA prêt (arbre des éléments)");
            }
            Err(e) => journal(&format!("WDA (--avec-wda) : {e:#}")),
        }
    }

    /// Hors mode wda et sans --avec-wda : ferme le runner WDA resté ouvert sur l'iPhone (session WDA d'avant
    /// avec --garder-wda), pour qu'il ne tourne pas pour rien.
    async fn fermer_wda_orphelin(self: Arc<Self>) {
        let debut = Instant::now();
        let doigt = loop {
            if let Some(d) = self.doigt() {
                break d;
            }
            if debut.elapsed() > Duration::from_secs(30) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        self.fermer_wda_par(&doigt, "inutile hors mode wda").await;
    }

    /// Arrête sur l'iPhone les processus de WDA, par CoreDevice.
    async fn fermer_wda_par(&self, doigt: &Doigt, pourquoi: &str) {
        let bundles = match &self.o.bundle {
            Some(b) => vec![b.clone()],
            None => self.iphone.runners_wda().await.unwrap_or_default(),
        };
        for b in bundles {
            let Ok(paquet) = crate::outils::chemin_app(&*self.provider, &b).await else { continue };
            match doigt.fermer_app(&paquet).await {
                Ok(n) if n > 0 => journal(&format!("WDA fermé sur l'iPhone ({b}) : {pourquoi}")),
                Ok(_) => {}
                Err(e) => journal(&format!("fermeture de WDA ({b}) : {e:#}")),
            }
        }
    }

    pub fn doigt(&self) -> Option<Doigt> {
        self.doigt.lock().unwrap().clone().filter(|d| d.vivant())
    }

    pub fn noter(&self, quoi: &str, role: &str, n: u64) {
        let jour = jour_local();
        let mut a = self.activite.lock().unwrap();
        let c = &mut a[jour.as_str()][role][quoi];
        *c = json!(c.as_u64().unwrap_or(0) + n);
        if quoi != "secondes" {
            *self.derniere_activite.lock().unwrap() = Some(Instant::now());
            self.toucher.utilise();
        }
    }

    pub fn activite(&self) -> Value {
        self.activite.lock().unwrap().clone()
    }

    fn ecrire_activite(&self) {
        let a = self.activite.lock().unwrap().clone();
        let _ = std::fs::create_dir_all(dossier_config());
        let _ = std::fs::write(dossier_config().join(format!("activite-{}.json", self.o.udid)), serde_json::to_string_pretty(&a).unwrap_or_default());
    }

    /// Le doigt après un lancement de WDA : XCTest reprend l'écran tactile à chaque démarrage, un doigt posé avant
    /// répond « ok » sans rien faire. On le refait.
    pub async fn refaire_doigt(&self) -> Result<()> {
        if self.o.lecture_seule {
            return Ok(());
        }
        *self.doigt.lock().unwrap() = None;
        let d = doigt::demarrer(self.provider.clone(), self.o.clavier == "azerty").await?;
        *self.doigt.lock().unwrap() = Some(d);
        Ok(())
    }

    /// Après le code, l'iPhone s'est-il ouvert ? Exemple restait sur son pavé et la ferme le disait ouvert (2026-12-24).
    /// Des chiffres perdus laissent le champ entamé, sans essai compté : on efface et on retape, une fois.
    async fn verifier_ouverture(&self, hid: &Doigt, code: String) -> Result<()> {
        for retape in [false, true] {
            let debut = Instant::now();
            while debut.elapsed() < Duration::from_millis(3500) {
                tokio::time::sleep(Duration::from_millis(200)).await;
                // muet : on ne sait pas, comme avant
                if crate::developpeur::verrouille(&*self.provider).await != Some(true) {
                    *self.dernier_code.lock().unwrap() = None;
                    return Ok(());
                }
            }
            if !retape && self.champ_du_code().await == Some(crate::pave::Champ::Entame) {
                journal("déverrouillage : chiffres perdus, champ effacé, code retapé");
                *self.dernier_code.lock().unwrap() = Some(Instant::now());
                hid.envoyer(Ordre::Code(format!("\u{8}{code}")))?;
                continue;
            }
            break;
        }
        journal("déverrouillage : code tapé, iPhone toujours verrouillé");
        bail!("iPhone toujours verrouillé après le code : est-ce bien celui de la ferme ?")
    }

    /// Le code est demandé à l'écran, aucun chiffre tapé (lu sur une capture). Erreur s'il en reste : le code partirait
    /// de travers et compterait comme un essai faux.
    async fn pave_vide(&self) -> Result<bool> {
        match self.champ_du_code().await {
            Some(crate::pave::Champ::Entame) => {
                *self.dernier_code.lock().unwrap() = None;
                bail!("des chiffres sont déjà saisis sur l'iPhone : rien n'a été tapé")
            }
            c => Ok(c.is_some()),
        }
    }

    async fn champ_du_code(&self) -> Option<crate::pave::Champ> {
        let png = tokio::time::timeout(Duration::from_secs(3), self.ecran.png()).await.ok()?.ok()?;
        tokio::task::spawn_blocking(move || crate::pave::champ(&image::load_from_memory(&png).ok()?.to_rgb8())).await.ok()?
    }

    /// Tape le code de l'iPhone là où il est demandé, une seule fois. L'appelant n'a pas à le connaître.
    pub async fn taper_code(&self) -> Result<&'static str> {
        let d = self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
        let code = code_iphone();
        if code.is_empty() {
            bail!("la ferme n'a pas le code de cet iPhone");
        }
        if !self.pave_vide().await? {
            bail!("aucune demande de code à l'écran : rien n'a été tapé");
        }
        let reste = self.dernier_code.lock().unwrap().map(|t| Duration::from_secs(10).saturating_sub(t.elapsed()));
        if reste.is_some_and(|r| !r.is_zero()) {
            bail!("un code vient d'être tapé : réessaie dans 10 s");
        }
        *self.dernier_code.lock().unwrap() = Some(Instant::now());
        // « \u{8} » : le champ peut être invisible et déjà entamé
        d.envoyer(Ordre::Code(format!("\u{8}{code}")))?;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(1200)).await;
            if self.champ_du_code().await.is_none() {
                return Ok("Code accepté");
            }
        }
        bail!("la demande de code est toujours là : est-ce bien le code de cet iPhone ?")
    }

    /// iPhone à bouton : on appuie comme à la main, et le journal d'iOS dit si le pavé s'est ouvert. Avec une empreinte
    /// enregistrée, iOS ne l'ouvre que si le capteur a déjà refusé un doigt ; sinon il attend le doigt, même quand c'est
    /// le vrai bouton qu'on presse avec un objet (SE A0401E, iOS 27.2.1, mesuré le 2026-12-20). On le dit alors, sans
    /// rien ouvrir d'autre. None : iOS ne dit pas s'il est verrouillé, l'ancienne méthode prend la suite.
    async fn deverrouiller_touch_id(&self, hid: &Doigt) -> Option<Result<()>> {
        let mut pave = crate::invite::Pave::lancer(self.provider.clone());
        let eteint = self.ecran_eteint_coredevice().await != Some(false);
        // Exemple (SE 3, iOS 27.2.1, 2026-12-26) répond « pas verrouillé » devant son pavé : ce « non » ne suffit pas,
        // l'écran tranche. Un « oui » est sûr.
        let verrouille = crate::developpeur::verrouille(&*self.provider).await?;
        if !verrouille && !eteint && self.champ_du_code().await.is_none() {
            return Some(Ok(()));
        }
        let code = code_iphone();
        let recent = self.dernier_code.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(10));
        if code.is_empty() || recent {
            return Some(if eteint { hid.bouton("accueil").await } else { Ok(()) });
        }
        if !verrouille {
            return Some(self.ouvrir_a_l_ecran(hid, &mut pave, eteint, code).await);
        }
        *self.dernier_code.lock().unwrap() = Some(Instant::now());
        let suite = async {
            if eteint {
                hid.bouton("accueil").await?;
                // plus près, iOS y voit un double appui (Wallet)
                tokio::time::sleep(Duration::from_millis(1100)).await;
            }
            if pave.pret(Duration::from_millis(500)).await {
                hid.bouton("accueil").await?;
                // iOS 26.6 n'annonce pas le pavé dans son journal : la capture le montre
                if !pave.affiche(Duration::from_millis(1200)).await && !self.pave_vide().await? {
                    // appui perdu pendant le réveil ? un dernier
                    hid.bouton("accueil").await?;
                    if !pave.affiche(Duration::from_millis(1200)).await && !self.pave_vide().await? {
                        *self.dernier_code.lock().unwrap() = None;
                        journal("déverrouillage : deux appuis, le pavé du code ne s'ouvre pas");
                        bail!("le pavé du code ne s'ouvre pas : si une empreinte est enregistrée, iOS attend le doigt (Réglages › Touch ID et code)");
                    }
                }
                // le pavé prend le clavier
                tokio::time::sleep(Duration::from_millis(300)).await;
            } else {
                hid.bouton("accueil").await?;
                tokio::time::sleep(Duration::from_millis(750)).await;
            }
            hid.envoyer(Ordre::Code(code))?;
            let debut = Instant::now();
            while debut.elapsed() < Duration::from_secs(5) {
                tokio::time::sleep(Duration::from_millis(150)).await;
                if crate::developpeur::verrouille(&*self.provider).await == Some(false) {
                    // bon code : reverrouillé aussitôt, il peut resservir sans attendre 10 s
                    *self.dernier_code.lock().unwrap() = None;
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    return hid.bouton("accueil").await;
                }
            }
            journal("déverrouillage : code tapé, iPhone toujours verrouillé");
            bail!("iPhone toujours verrouillé après le code : est-ce bien celui de la ferme ?")
        };
        Some(suite.await)
    }

    /// iOS se dit ouvert mais l'écran était éteint, ou montre un pavé : allumer, ouvrir, et ne taper le code que devant
    /// un champ vide. Sans pavé après deux appuis, il était vraiment ouvert.
    async fn ouvrir_a_l_ecran(&self, hid: &Doigt, pave: &mut crate::invite::Pave, eteint: bool, code: String) -> Result<()> {
        if eteint {
            hid.bouton("accueil").await?;
            // plus près, iOS y voit un double appui (Wallet)
            tokio::time::sleep(Duration::from_millis(1100)).await;
            hid.bouton("accueil").await?;
            pave.affiche(Duration::from_millis(1200)).await;
        }
        if !self.pave_vide().await? {
            return Ok(());
        }
        // le pavé prend le clavier
        tokio::time::sleep(Duration::from_millis(300)).await;
        *self.dernier_code.lock().unwrap() = Some(Instant::now());
        hid.envoyer(Ordre::Code(code))?;
        let debut = Instant::now();
        while debut.elapsed() < Duration::from_secs(5) {
            tokio::time::sleep(Duration::from_millis(500)).await;
            if self.champ_du_code().await.is_none() {
                *self.dernier_code.lock().unwrap() = None;
                return Ok(());
            }
        }
        journal("déverrouillage : code tapé, le pavé est toujours là");
        bail!("iPhone toujours verrouillé après le code : est-ce bien celui de la ferme ?")
    }

    pub async fn bouton(&self, nom: &str) -> Result<()> {
        let Some(hid) = self.doigt() else { return self.wda.bouton(nom).await };
        let mut nom = nom;
        if nom == "accueil" && self.video_wda() && self.verrouille().await {
            nom = "deverrouiller"; // Accueil déverrouille aussi
        }
        match nom {
            "deverrouiller" => {
                // réveil, glissé vers le haut (iPhone sans bouton), puis le code s'il est connu
                let home = self.bouton_home.load(Ordering::Relaxed);
                if home && let Some(r) = self.deverrouiller_touch_id(&hid).await {
                    return r;
                }
                // Écran éteint avant l'appui ? Une capture CoreDevice part tout de suite : noire, elle revient en
                // ~0,1 s (petite image) ; allumé, elle met ~0,5 s et on ne l'attend pas.
                let e = self.ecran.clone();
                let avant = tokio::spawn(async move {
                    let png = e.png().await.ok()?;
                    Some(image::load_from_memory(&png).ok()?.to_luma8().pixels().map(|p| p.0[0]).max().unwrap_or(0) < 12)
                });
                hid.bouton("accueil").await?;
                // écran éteint avant l'appui ? (capture noire, ~0,1 s). Sans réponse à temps (iPhone qui sort d'une
                // longue veille), on fait comme s'il l'était.
                let eteint = !matches!(tokio::time::timeout(Duration::from_millis(300), avant).await, Ok(Ok(Some(false))));
                if home {
                    // « Appuyez sur le bouton principal pour déverrouiller » : le 1er appui allume, le 2e ouvre
                    // « Touch ID / Utiliser le code » (mesuré sur un SE 3 : à 150 ms le 2e appui est perdu, 400 passe
                    // écran allumé). Écran éteint, le SE 4E5F60 perdait encore le 2e appui à 400 ms (2026-12-12) :
                    // 1,1 s, assez loin aussi du double appui qui ouvre Wallet.
                    tokio::time::sleep(Duration::from_millis(if eteint { 1100 } else { 400 })).await;
                    hid.bouton("accueil").await?;
                } else {
                    // Exemple (iPhone 12 mini, 2026-12-13) écran éteint depuis 4 min : glissé à 300 ms perdu, l'écran
                    // s'allumait encore ; le code partait sur l'écran verrouillé. 900 ms écran éteint.
                    tokio::time::sleep(Duration::from_millis(if eteint { 900 } else { 300 })).await;
                    hid.envoyer(Ordre::Glisser { x1: 0.5, y1: 0.96, x2: 0.5, y2: 0.45, ms: 200 })?;
                }
                let code = code_iphone();
                // pas deux codes en 10 s : des clics répétés sur un mauvais code finiraient par bloquer l'iPhone
                let recent = self.dernier_code.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(10));
                if code.is_empty() || recent {
                    if recent && !home && crate::developpeur::verrouille(&*self.provider).await == Some(true) {
                        bail!("un code vient d'être tapé sans effet : réessaie dans 10 s");
                    }
                    return Ok(());
                }
                *self.dernier_code.lock().unwrap() = Some(Instant::now());
                // Touch ID : pas de touche à l'écran. Un chiffre tapé au clavier sur l'invite « Touch ID / Utiliser
                // le code » ouvre le pavé et compte. (Toucher « Utiliser le code » tombait sur une touche du pavé
                // quand iOS l'affiche d'emblée, après un code faux : chiffre en trop, essai compté.)
                // mesuré sur un SE 3 : un chiffre tapé juste après le 2e appui (400 ms après le 1er) compte ;
                // 300 ms après le 1er, le pavé s'ouvre mais le chiffre se perd. Petite marge.
                if home {
                    // mesuré sur un SE 3 (A0401E) parti écran éteint : à 150 ms, l'invite n'est pas prête et les 4
                    // premiers chiffres se perdent. Écran déjà allumé, 150 ms suffisent.
                    tokio::time::sleep(Duration::from_millis(if eteint { 750 } else { 150 })).await;
                }
                // déjà ouvert : le code s'écrirait dans l'app affichée (Telegram, Exemple, 2026-12-20)
                let ouvert = async || !home && crate::developpeur::verrouille(&*self.provider).await == Some(false);
                if ouvert().await {
                    *self.dernier_code.lock().unwrap() = None;
                    return Ok(());
                }
                let mut touches = None;
                if code.chars().all(|c| c.is_ascii_digit()) && self.wda_actif() && !self.touches_invisibles.load(Ordering::Relaxed) {
                    let debut = Instant::now();
                    let fin = debut + Duration::from_secs(5);
                    let mut reglisse = home;
                    while touches.is_none() && Instant::now() < fin {
                        touches = self.wda.touches_code().await;
                        if touches.is_none() {
                            // pas de pavé après 1,5 s : le glissé s'est perdu (écran qui s'allumait), un 2e
                            if !reglisse && debut.elapsed() > Duration::from_millis(1500) {
                                reglisse = true;
                                hid.envoyer(Ordre::Glisser { x1: 0.5, y1: 0.96, x2: 0.5, y2: 0.45, ms: 200 })?;
                            }
                            tokio::time::sleep(Duration::from_millis(300)).await;
                        }
                    }
                    self.touches_invisibles.store(touches.is_none(), Ordering::Relaxed);
                }
                if let Some(t) = touches {
                    for c in code.chars() {
                        let (x, y) = t[&c];
                        hid.envoyer(Ordre::Poser(x, y))?;
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        hid.envoyer(Ordre::Lever(Some((x, y))))?;
                        tokio::time::sleep(Duration::from_millis(150)).await;
                    }
                } else {
                    // le pavé est déjà là après la touche « Utiliser le code » (iPhone à bouton home)
                    if !home {
                        tokio::time::sleep(Duration::from_millis(450)).await;
                        if ouvert().await {
                            *self.dernier_code.lock().unwrap() = None;
                            return Ok(());
                        }
                    }
                    hid.envoyer(Ordre::Code(code.clone()))?;
                    if home {
                        // Si l'iPhone était déjà déverrouillé (invisible sur iOS 27), les chiffres ont pu ouvrir la
                        // recherche : un appui sur Accueil la referme et ne gêne pas sinon. En fond.
                        let h = hid.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(600)).await;
                            let _ = h.bouton("accueil").await;
                        });
                    }
                }
                if home { Ok(()) } else { self.verifier_ouverture(&hid, code).await }
            }
            "verrouiller" => {
                *self.dernier_code.lock().unwrap() = None;
                let debut = Instant::now();
                if !self.wda_actif() {
                    // sans WDA : la capture CoreDevice (0,1 s) dit si l'écran est déjà éteint. Un appui à
                    // l'aveugle rallumait un écran éteint.
                    if self.ecran_eteint_coredevice().await == Some(true) {
                        return Ok(());
                    }
                    for essai in 0..2 {
                        if essai > 0 && self.toucher.touche_depuis(debut) {
                            bail!("iPhone pris en main : laissé allumé");
                        }
                        hid.bouton("verrouiller").await?;
                        tokio::time::sleep(Duration::from_millis(2000)).await;
                        // pas de capture : rien ne dit que l'appui a raté
                        if self.ecran_eteint_coredevice().await != Some(false) {
                            return Ok(());
                        }
                    }
                    bail!("l'écran reste allumé après deux appuis sur le bouton latéral");
                }
                // un appui sur le bouton latéral d'un iPhone déjà éteint le rallumerait
                if self.ecran_noir().await {
                    return Ok(());
                }
                // appui HID, puis WDA, puis HID encore : seul l'écran éteint compte. /wda/lock répond 500 sur iOS 27
                // même quand il a marché (il attend /wda/locked, toujours faux). Écran resté allumé : une erreur, pour
                // que la ferme réessaie (Exemple restée ouverte 87 min après un échec rendu « ok », 2026-12-15).
                for essai in 0..3 {
                    // quelqu'un le tient : insister s'ajouterait à ses propres appuis (Siri)
                    if essai > 0 && self.toucher.touche_depuis(debut) {
                        bail!("iPhone pris en main : laissé allumé");
                    }
                    if essai == 1 {
                        let _ = tokio::time::timeout(Duration::from_secs(5), self.wda.bouton("verrouiller")).await;
                    } else {
                        hid.bouton("verrouiller").await?;
                    }
                    for _ in 0..6 {
                        tokio::time::sleep(Duration::from_millis(500)).await;
                        if self.ecran_noir().await {
                            return Ok(());
                        }
                    }
                }
                journal("verrouillage raté : l'écran reste allumé");
                bail!("l'écran reste allumé : iPhone pas verrouillé")
            }
            "apps" => {
                // le double appui sur Accueil ouvre le sélecteur d'apps
                hid.bouton("accueil").await?;
                hid.bouton("accueil").await
            }
            _ => hid.bouton(nom).await,
        }
    }

    /// Verrouille après un travail fini tout seul, sauf si quelqu'un a pris l'iPhone en main entre-temps : nos appuis
    /// sur le bouton latéral s'ajoutaient aux siens et ouvraient Siri (17 Pro, 2026-12-15).
    async fn rendormir(&self) -> Result<()> {
        if self.toucher.en_main() {
            journal("iPhone en main : laissé allumé");
            return Ok(());
        }
        self.bouton("verrouiller").await
    }

    /// Tant que la garde vit, la surveillance laisse WDA travailler (il peut se taire longtemps).
    pub fn occuper(&self) -> Occupe<'_> {
        self.occupe.fetch_add(1, Ordering::Relaxed);
        Occupe(&self.occupe)
    }

    /// Les images par seconde à demander à WDA maintenant : pleine cadence si une page regarde, IPS_CARTE si
    /// seules des cartes de la flotte regardent, sinon vignette.
    pub fn cadence_du_moment(&self) -> u32 {
        if !self.pleine.load(Ordering::Relaxed) {
            return self.ips_cache.load(Ordering::Relaxed);
        }
        let ips = self.ips.load(Ordering::Relaxed);
        if self.cartes_seules.load(Ordering::Relaxed) { ips.min(IPS_CARTE) } else { ips }
    }

    /// Écran éteint, d'après une capture CoreDevice (noire quand l'écran est éteint). None : pas de capture.
    async fn ecran_eteint_coredevice(&self) -> Option<bool> {
        let png = tokio::time::timeout(Duration::from_secs(3), self.ecran.png()).await.ok()?.ok()?;
        let i = image::load_from_memory(&png).ok()?;
        Some(i.to_luma8().pixels().map(|p| p.0[0]).max().unwrap_or(0) < 12)
    }

    /// Écran éteint, d'après WDA, ou d'après CoreDevice si WDA se tait : bloqué par la feuille de mot de passe de
    /// l'App Store, il gardait la question 30 s et l'appui ne partait jamais (Exemple et Exemple, 2026-12-24).
    async fn ecran_noir(&self) -> bool {
        match tokio::time::timeout(Duration::from_secs(3), self.wda.ecran_eteint()).await {
            Ok(b) => b,
            Err(_) => self.ecran_eteint_coredevice().await == Some(true),
        }
    }

    /// L'iPhone dort-il ? Sans capture (liaison coupée), d'après notre dernier verrouillage.
    pub async fn dort(&self) -> bool {
        self.ecran_eteint_coredevice().await.unwrap_or_else(|| self.toucher.endormi())
    }

    /// iOS allume l'écran quand une vidéo CoreDevice s'ouvre, et la recopie l'empêche ensuite de s'éteindre. Une
    /// relance seule (liaison muette 5 s) laissait donc l'iPhone allumé alors que la ferme le croyait verrouillé
    /// (Exemple, 23 min, 2026-12-16). Appelé quand il dormait avant l'ouverture : il est rendormi, sauf si quelqu'un
    /// s'en sert entre-temps.
    pub fn rendormir_apres_ouverture(self: Arc<Self>) {
        tokio::spawn(async move {
            let debut = Instant::now();
            self.toucher.utilise(); // les contacts à la main sont écoutés pendant ce temps
            // plusieurs fois : le son se rouvre de son côté, parfois après la vidéo
            for pause in [3, 6, 10] {
                tokio::time::sleep(Duration::from_secs(pause)).await;
                let depuis = |t: &Mutex<Option<Instant>>| t.lock().unwrap().is_some_and(|t| t >= debut);
                let (regardee, _) = regards(&self.pages_vues.lock().unwrap(), self.diffuseur.spectateurs());
                if regardee || depuis(&self.derniere_activite) || depuis(&self.dernier_code) || self.toucher.touche_depuis(debut) {
                    return;
                }
                // éteint, la capture revient en 0,1 s ; allumé avec la vidéo ouverte, elle dépasse souvent nos 3 s
                // (Exemple : 3 à 10 s) : sans réponse, il est tenu pour allumé
                if self.ecran_eteint_coredevice().await == Some(true) {
                    continue;
                }
                match self.bouton("verrouiller").await {
                    Ok(()) => journal("écran rallumé par l'ouverture de la vidéo : iPhone rendormi"),
                    Err(e) => journal(&format!("écran rallumé par l'ouverture de la vidéo, pas rendormi : {e:#}")),
                }
            }
            self.toucher.verrouille();
        });
    }

    pub async fn verrouille(&self) -> bool {
        match self.wda.appel("GET", "/wda/locked", None, Duration::from_secs(2)).await {
            Ok(v) => v["value"].as_bool().unwrap_or(false),
            Err(_) => false,
        }
    }

    /// Capture PNG : par WDA quand il filme, sinon par CoreDevice (comme la session Python)
    pub async fn capturer(&self) -> Result<Vec<u8>> {
        if self.video_wda() { self.wda.capture().await } else { self.ecran.png().await }
    }

    /// Une page devient visible ou cachée : pleine qualité si au moins une est vue, sinon vignette.
    /// Une carte de la flotte seule (aperçu) : cadence réduite, 19 cartes à 60 i/s saturaient le Mac (2026-12-14).
    pub async fn visible(&self, oui: bool, page: String, partie: bool, carte: bool) {
        let (pleine, cartes) = {
            let mut p = self.pages_vues.lock().unwrap();
            if partie {
                p.remove(&page);
            } else {
                p.insert(page, PageVue { vue: oui, carte, a: Instant::now() });
            }
            let vues: Vec<bool> = p.values().filter(|p| p.vue).map(|p| p.carte).collect();
            (p.is_empty() || !vues.is_empty(), !vues.is_empty() && vues.iter().all(|c| *c))
        };
        let avant_cartes = self.cartes_seules.swap(cartes, Ordering::Relaxed);
        if self.pleine.swap(pleine, Ordering::Relaxed) == pleine {
            if pleine && avant_cartes != cartes && self.video_wda() {
                journal(&format!("cadence : {} i/s ({})", self.cadence_du_moment(), if cartes { "cartes de la flotte seules" } else { "page en grand" }));
                let _ = self.wda.reglages_video(self.cadence_du_moment(), self.o.qualite, self.echelle).await;
            }
            return;
        }
        journal(&if pleine { format!("page visible : {} i/s", self.cadence_du_moment()) } else { format!("aucune page visible : vignette ({} i/s)", self.ips_cache.load(Ordering::Relaxed)) });
        if self.video_wda() {
            let ips = self.cadence_du_moment();
            let _ = self.wda.reglages_video(ips, self.o.qualite, self.echelle).await;
        }
        self.diffuseur.demander(Demande::Vignette(!pleine));
    }

    pub async fn sante(&self) -> Value {
        if let Some(r) = self.redemarrage.lock().unwrap().clone() {
            // l'iPhone est éteint ou attend son premier déverrouillage : rien d'autre n'a de sens
            return json!({"titre": self.titre, "etat": "attention", "age_image": null, "raisons": [r], "doigt": false, "wda": null,
                          "regardee": false, "suiveurs": self.maitre.suiveurs().len(), "moteur": "rust"});
        }
        let mut raisons = Vec::new();
        let doigt = self.doigt().is_some();
        if !self.o.lecture_seule && !doigt {
            raisons.push("doigt HID perdu".to_owned());
        }
        let ok = if !self.wda_actif() {
            None
        } else {
            let vu = *self.wda_vu.lock().unwrap();
            let ok = if vu.0.is_none_or(|t| t.elapsed() > Duration::from_secs(5)) {
                let ok = self.wda.pret(Duration::from_secs(2)).await;
                *self.wda_vu.lock().unwrap() = (Some(Instant::now()), ok);
                ok
            } else {
                vu.1
            };
            if !ok {
                raisons.push("WDA ne répond pas".to_owned());
            }
            Some(ok)
        };
        let flux = self.diffuseur.spectateurs();
        let total = flux.2;
        let (regardee, apercus) = regards(&self.pages_vues.lock().unwrap(), flux);
        // CoreDevice : un écran immobile n'envoie rien ; une image clef réclamée avant de conclure au flux mort
        let age = self.diffuseur.age_image();
        if !self.video_wda() && total > 0 {
            if age.is_none_or(|a| a > 15.0) {
                self.diffuseur.demander(Demande::Clef);
            }
            if age.is_none_or(|a| a > 30.0) {
                raisons.push(match age {
                    Some(a) => format!("pas d'image depuis {} s", a.round()),
                    None => "pas d'image".to_owned(),
                });
            }
        }
        self.toucher.regarde(regardee || apercus > 0);
        let inactif = self.derniere_activite.lock().unwrap().map(|t| t.elapsed().as_secs());
        json!({"titre": self.titre, "etat": if raisons.is_empty() { "ok" } else { "attention" }, "raisons": raisons,
               "age_image": age, "doigt": doigt, "wda": ok, "regardee": regardee, "apercus": apercus,
               "suiveurs": self.maitre.suiveurs().len(), "inactif": inactif, "main": self.toucher.il_y_a(), "moteur": "rust",
               "occupe": self.occupe.load(Ordering::Relaxed) > 0,
               "code_au_depart": self.code_au_depart.load(Ordering::Relaxed)})
    }

    /// Installe WDA s'il manque, puis le lance (gardien ou runner de la session).
    async fn lancer_wda_une_fois(&self) -> Result<()> {
        if self.touch_id.load(Ordering::Relaxed) {
            bail!(crate::empreinte::MESSAGE_TOUCH_ID);
        }
        crate::installation::verifier_wda_installe(&self.iphone, &*self.provider, self.o.bundle.as_deref(), self.o.ipa_wda.as_deref(), false, |m| {
            journal(m);
            self.diffuseur.annoncer(m, 0);
        })
        .await?;
        let bundle = match &self.o.bundle {
            Some(b) => b.clone(),
            None => self.iphone.runners_wda().await?.into_iter().next().ok_or_else(|| anyhow!("aucun WDA installé sur l'iPhone"))?,
        };
        // WDA muet après INVITE_CODE : iOS demande le code pour XCTest (« Saisissez le code de l'iPhone pour XCTest »,
        // Enable UI Automation), en feuille sans pavé visible quand le clavier HID est branché (Exemple, 2026-12-14).
        // 1) le code tapé au clavier HID dans cette feuille, rien touché à l'écran ; 2) toujours muet : déverrouillage
        // (il referme la feuille) et WDA relancé, le code retapé si besoin. Plus de passage par Réglages ›
        // Développement (2.1.21 à 2.1.28) : il refermait la feuille sans y répondre, et les iPhones relançaient
        // WDA en boucle.
        for tentative in 0..2 {
            journal(&format!("lancement de WDA : {bundle}"));
            let agi = AtomicBool::new(false);
            let invite_vue = AtomicBool::new(false);
            // lancement fini en erreur : plus rien n'attend le code, on relance tout de suite (Exemple a attendu 25 s,
            // code retapé trois fois dans le vide, 2026-12-20)
            let echoue = AtomicBool::new(false);
            let guetteur = crate::invite::Guetteur::lancer(self.provider.clone());
            let surveille = async {
                let debut = Instant::now();
                let mut vu = Instant::now();
                // dès que l'invite est là (journal de l'iPhone, invite.rs) ; sinon, WDA muet après INVITE_CODE
                // (un iPhone branché à l'instant ne demande le code que 12 à 18 s après le lancement : tapé avant, il
                // tombe à côté, Exemple 2026-12-20)
                while !guetteur.etat().a_taper() && debut.elapsed() < if guetteur.lit() { INVITE_JOURNAL } else { INVITE_CODE } {
                    // l'invite attendue : rien d'autre ne la retarde
                    if !guetteur.etat().attendu() && vu.elapsed() > Duration::from_secs(1) {
                        if self.wda.pret(Duration::from_millis(500)).await {
                            return std::future::pending::<bool>().await;
                        }
                        vu = Instant::now();
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                if self.wda.pret(Duration::from_millis(if guetteur.etat().attendu() { 250 } else { 1000 })).await {
                    return std::future::pending::<bool>().await;
                }
                journal(&format!("WDA attend après {:.1} s ({:?})", debut.elapsed().as_secs_f32(), guetteur.etat()));
                // iPhone à bouton avec une empreinte : seul un doigt valide l'invite (empreinte.rs)
                if self.bouton_home.load(Ordering::Relaxed) && self.invite_touch_id().await.is_some() {
                    invite_vue.store(true, Ordering::Relaxed);
                    journal(crate::empreinte::POSE_TON_DOIGT);
                    self.diffuseur.annoncer(crate::empreinte::POSE_TON_DOIGT, crate::empreinte::ATTENTE_DOIGT.as_millis() as u32);
                    let pose = Instant::now();
                    while pose.elapsed() < crate::empreinte::ATTENTE_DOIGT {
                        if self.wda.pret(Duration::from_secs(1)).await {
                            return std::future::pending::<bool>().await;
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    self.touch_id.store(true, Ordering::Relaxed);
                    return false;
                }
                agi.store(true, Ordering::Relaxed);
                if self.doigt().is_none()
                    && let Err(e) = self.refaire_doigt().await
                {
                    journal(&format!("doigt HID : {e:#}"));
                }
                self.code_au_depart.store(true, Ordering::Relaxed);
                let code = code_iphone();
                if code.is_empty() {
                    journal("WDA muet : iOS attend sans doute le code pour XCTest, que la ferme ne connaît pas");
                    return false;
                }
                // Pas deux codes en 10 s : des codes répétés finiraient par bloquer l'iPhone. Mais quand iOS dit attendre
                // celui-ci, le dernier était celui du déverrouillage : 2 s, le temps qu'il finisse (glissé, code,
                // Accueil). Exemple, déverrouillé puis passé en WDA, attendait 5 s pour rien (2026-12-17).
                let ecart = Duration::from_secs(if guetteur.etat().attendu() { 2 } else { 10 });
                let reste = self.dernier_code.lock().unwrap().map(|t| ecart.saturating_sub(t.elapsed()));
                if let Some(r) = reste.filter(|r| !r.is_zero()) {
                    tokio::time::sleep(r + Duration::from_millis(100)).await;
                }
                if let Some(d) = self.doigt().filter(|_| !echoue.load(Ordering::Relaxed)) {
                    journal("WDA muet : code tapé dans l'invite d'XCTest");
                    *self.dernier_code.lock().unwrap() = Some(Instant::now());
                    if let Err(e) = d.envoyer(Ordre::Code(code)) {
                        journal(&format!("code : {e:#}"));
                    }
                    let (mut retape, mut retapes_invite) = (false, 0);
                    let mut tape = Instant::now();
                    while tape.elapsed() < Duration::from_secs(18) && !echoue.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        // l'invite est peut-être venue après la première frappe, tombée à côté : iOS le dit (toujours
                        // pas d'accord), sinon 10 s. Une fois à l'aveugle, trois quand iOS dit l'attendre toujours ;
                        // jamais après son accord (WDA finit de s'ouvrir).
                        if self.wda.pret(Duration::from_millis(500)).await {
                            return std::future::pending::<bool>().await;
                        }
                        if echoue.load(Ordering::Relaxed) {
                            break;
                        }
                        let etat = guetteur.etat();
                        let encore = if etat.attendu() {
                            retapes_invite < 3 && etat.a_taper() && tape.elapsed() > Duration::from_millis(2500)
                        } else {
                            !retape && etat == crate::invite::Invite::Rien && tape.elapsed() > Duration::from_secs(10)
                        };
                        if encore {
                            if etat.attendu() { retapes_invite += 1 } else { retape = true }
                            tape = Instant::now();
                            journal("toujours pas d'accord d'iOS : champ effacé, code retapé");
                            *self.dernier_code.lock().unwrap() = Some(Instant::now());
                            let _ = d.envoyer(Ordre::Code(format!("\u{8}{}", code_iphone())));
                        }
                    }
                }
                if tentative == 0 {
                    journal("WDA muet après le code : déverrouillage, puis WDA relancé");
                    if let Err(e) = self.bouton("deverrouiller").await {
                        journal(&format!("déverrouillage : {e:#}"));
                    }
                    tokio::time::sleep(Duration::from_millis(2500)).await;
                    return true;
                }
                journal("WDA toujours muet après le code et le déverrouillage");
                false
            };
            tokio::pin!(surveille);
            let mut fait: Option<bool> = None;
            let r = {
                let lancement = self.lancer_wda_brut(&bundle);
                tokio::pin!(lancement);
                loop {
                    tokio::select! {
                        r = &mut lancement => break r,
                        ok = &mut surveille, if fait.is_none() => {
                            if self.touch_id.load(Ordering::Relaxed) {
                                break Err(anyhow!(crate::empreinte::MESSAGE_TOUCH_ID));
                            }
                            fait = Some(ok);
                        }
                    }
                }
            };
            // « Annuler » touché à la main : le gardien s'arrête, l'invite a bien été vue
            if r.is_err() && (self.touch_id.load(Ordering::Relaxed) || invite_vue.load(Ordering::Relaxed)) {
                self.touch_id.store(true, Ordering::Relaxed);
                self.fermer_invites_touch_id().await;
                bail!(crate::empreinte::MESSAGE_TOUCH_ID);
            }
            match r {
                Ok(runner) => {
                    if let Some(runner) = runner {
                        *self.runner.lock().await = Some(runner);
                    }
                    return Ok(());
                }
                Err(e) if agi.load(Ordering::Relaxed) && tentative < 1 => {
                    echoue.store(true, Ordering::Relaxed);
                    journal(&format!("lancement de WDA interrompu ({e:#})"));
                    let ok = match fait {
                        Some(ok) => ok,
                        None => tokio::time::timeout(Duration::from_secs(90), &mut surveille).await.unwrap_or(false),
                    };
                    if !ok {
                        return Err(e).with_context(|| format!("WDA ({bundle}) n'a pas démarré"));
                    }
                }
                Err(e) => return Err(e).with_context(|| format!("WDA ({bundle}) n'a pas démarré")),
            }
        }
        bail!("WDA ({bundle}) n'a pas démarré après le code et le déverrouillage")
    }

    /// Le bouton « Annuler » de l'invite Touch ID d'XCTest, si elle est à l'écran.
    async fn invite_touch_id(&self) -> Option<(f64, f64)> {
        let png = tokio::time::timeout(Duration::from_secs(6), self.ecran.png()).await.ok()?.ok()?;
        crate::empreinte::annuler(&png)
    }

    /// WDA d'abord fermé (sinon il redemande), puis toutes les invites Touch ID empilées, une par une.
    async fn fermer_invites_touch_id(&self) {
        journal("pas de doigt posé : invite Touch ID fermée, WDA pas relancé");
        crate::garde::arreter(&self.o.udid);
        let Some(d) = self.doigt() else { return };
        self.fermer_wda_par(&d, "il redemanderait Touch ID").await;
        for _ in 0..8 {
            let Some((x, y)) = self.invite_touch_id().await else { return };
            let _ = d.envoyer(Ordre::Poser(x, y));
            tokio::time::sleep(Duration::from_millis(70)).await;
            let _ = d.envoyer(Ordre::Lever(Some((x, y))));
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
    }

    /// Lance WDA une fois : par un gardien à part si la session le garde (WDA survit à la session, relance de la
    /// ferme sans attendre WDA), sinon dans la session (le runner rendu).
    async fn lancer_wda_brut(&self, bundle: &str) -> Result<Option<idevice::services::dvt::xctest::WdaBridgedRunHandle>> {
        if self.o.garder_wda {
            crate::garde::lancer(&self.o.udid, bundle, &self.wda, Duration::from_secs(90)).await?;
            return Ok(None);
        }
        self.iphone.lancer_wda(bundle, Duration::from_secs(90)).await.map(Some).map_err(|e| {
            let texte = format!("{e:#}");
            anyhow!("{texte}{}", crate::garde::explication_refus(&texte))
        })
    }

    /// Lance WDA (ou se rebranche sur celui qui tourne) et ouvre sa session.
    async fn demarrer_wda(&self) -> Result<()> {
        if !self.wda.pret(Duration::from_secs(3)).await {
            match self.lancer_wda_une_fois().await {
                // iOS refuse de lancer le WDA installé (NSError 2) : souvent un ancien WDA signé par un certificat
                // révoqué depuis, qui tournait encore. On le remplace par le WDA signé de la ferme, une fois.
                // Déjà le sien : iOS attend seulement l'accord d'Apple, une réinstallation le ferait repartir de zéro.
                Err(e)
                    if format!("{e:#}").contains("NSError 2")
                        && crate::installation::ipa_wda(self.o.ipa_wda.as_deref()).is_some()
                        && !crate::installation::deja_celui_de_la_ferme(&self.o.udid, self.o.ipa_wda.as_deref()) =>
                {
                    journal(&format!("{e:#}"));
                    journal("WDA refusé par iOS : réinstallation du WDA signé de la ferme, puis nouvel essai");
                    self.diffuseur.annoncer("WDA refusé par iOS : réinstallation…", 0);
                    for b in self.iphone.runners_wda().await.unwrap_or_default() {
                        if self.o.bundle.as_deref().is_none_or(|x| x == b) {
                            let mut proxy = <idevice::installation_proxy::InstallationProxyClient as idevice::IdeviceService>::connect(&*self.provider).await?;
                            proxy.uninstall(&b, None).await.with_context(|| format!("désinstallation de {b}"))?;
                        }
                    }
                    self.lancer_wda_une_fois().await?;
                }
                r => r?,
            }
        } else {
            journal("WDA tournait déjà sur l'iPhone : on s'y rebranche");
        }
        for essai in 0..6 {
            self.wda.oublier_session();
            match self.wda.preparer().await {
                Ok(()) => {
                    // Les anciens WDA coupaient correction automatique et prédiction à chaque lancement ; celui
                    // d'ios-scrcpy n'y touche plus. Remis une seule fois par iPhone : ensuite, ses réglages sont les siens.
                    let cle = format!("clavier-rendu:{}", self.o.udid);
                    if crate::memoire::lire(&cle).is_null() {
                        match self.wda.rendre_clavier().await {
                            Ok(_) => {
                                journal("clavier : correction automatique et prédiction remises (coupées par l'ancien WDA)");
                                crate::memoire::ecrire(&cle, json!(true));
                            }
                            Err(e) => journal(&format!("clavier : réglages pas remis ({e:#})")),
                        }
                    }
                    return Ok(());
                }
                Err(e) if essai == 5 => bail!("WDA répond mais la session a échoué : {e}"),
                Err(_) => tokio::time::sleep(Duration::from_secs(2)).await,
            }
        }
        Ok(())
    }

    /// Raccourci « ios-scrcpy » installé sur l'iPhone depuis le lien iCloud de l'utilisateur (config de la ferme) :
    /// fiche ouverte, « Ajouter ce raccourci » touché, puis un premier lancement où « Toujours autoriser » (accès au
    /// presse-papiers) est touché. Repérés sur des captures, touchés au doigt HID : ni WDA ni signature. Lancé à
    /// part (jusqu'à une minute) ; noté par iPhone, pas refait sauf `forcer`.
    pub fn installer_raccourci(self: &Arc<Self>, forcer: bool) -> Result<&'static str> {
        let lien = crate::raccourci::lien_ferme()
            .ok_or_else(|| anyhow!("pas de lien de raccourci sur ce serveur : crée le tien dans l'app (Paramètres › Raccourci « ios-scrcpy »)"))?;
        let cle = format!("raccourci:{}", self.o.udid);
        if !forcer && crate::memoire::lire(&cle).as_str() == Some(lien.as_str()) {
            return Ok("Raccourci déjà installé sur cet iPhone");
        }
        self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
        if RACCOURCI_EN_COURS.swap(true, Ordering::SeqCst) {
            return Ok("Installation du raccourci déjà en cours");
        }
        let s = self.clone();
        tokio::spawn(async move {
            let r = tokio::time::timeout(Duration::from_secs(90), s.installer_raccourci_une_fois(&lien))
                .await
                .unwrap_or_else(|_| Err(anyhow!("plus de 90 s")));
            let texte = match &r {
                Ok(()) => {
                    crate::memoire::ecrire(&cle, json!(lien));
                    "raccourci « ios-scrcpy » installé".to_owned()
                }
                Err(e) => format!("raccourci pas installé : {e:#}"),
            };
            journal(&texte);
            s.diffuseur.annoncer(&texte, 0);
            *RACCOURCI_FIN.lock().unwrap() = Some((r.is_ok(), texte));
            RACCOURCI_EN_COURS.store(false, Ordering::SeqCst);
        });
        *RACCOURCI_FIN.lock().unwrap() = None;
        Ok("Installation du raccourci lancée : l'iPhone affiche l'avancement")
    }

    /// Wi-Fi de base de la ferme posé sur cet iPhone : profil déposé par USB puis validé dans Réglages (WDA pour
    /// les boutons, doigt HID pour le code). Lancé à part (2 min au plus) ; rien si le profil y est déjà.
    pub fn installer_wifi(self: &Arc<Self>, forcer: bool) -> Result<&'static str> {
        let r = crate::wifi::reglage_ferme(&self.o.udid)
            .ok_or_else(|| anyhow!("pas de Wi-Fi réglé pour ce serveur : ajoute-le dans l'app (Paramètres › Wi-Fi des iPhones)"))?;
        let nom = r.nom.clone();
        if WIFI_EN_COURS.swap(true, Ordering::SeqCst) {
            return Ok("Profil Wi-Fi déjà en cours de pose");
        }
        *WIFI_FIN.lock().unwrap() = None;
        *WIFI_ETAPE.lock().unwrap() = "dépôt du profil".into();
        let s = self.clone();
        tokio::spawn(async move {
            *WIFI_ETAPE.lock().unwrap() = "attend son tour (un iPhone à la fois sur ce serveur)".into();
            let tour = crate::wifi::attendre_son_tour().await;
            *WIFI_ETAPE.lock().unwrap() = "dépôt du profil".into();
            WIFI_DEVERROUILLE.store(false, Ordering::SeqCst);
            let r = tokio::time::timeout(Duration::from_secs(120), s.installer_wifi_une_fois(&r, forcer))
                .await
                .unwrap_or_else(|_| Err(anyhow!("plus de 2 min")));
            // rendu comme trouvé : verrouillé s'il l'était
            if WIFI_DEVERROUILLE.swap(false, Ordering::SeqCst) {
                if !s.toucher.en_main() {
                    let _ = s.bouton("accueil").await;
                    tokio::time::sleep(Duration::from_millis(600)).await;
                }
                let _ = s.rendormir().await;
            }
            drop(tour);
            let texte = match &r {
                Ok(t) => t.clone(),
                Err(e) => format!("Wi-Fi {nom} pas posé : {e:#}"),
            };
            journal(&texte);
            s.diffuseur.annoncer(&texte, 0);
            *WIFI_FIN.lock().unwrap() = Some((r.is_ok(), texte));
            WIFI_EN_COURS.store(false, Ordering::SeqCst);
        });
        Ok("Pose du profil Wi-Fi lancée : l'iPhone affiche Réglages")
    }

    /// « Faire confiance à cet ordinateur ? » par-dessus l'écran : « Oui », puis le code de l'iPhone. L'alerte est
    /// reconnue à son texte, lu par WDA. `demande` : quelqu'un la voit et le demande, ses boutons suffisent (SE sans
    /// WDA). Rend vrai si elle a été acceptée.
    pub async fn accepter_confiance(&self, demande: bool) -> Result<bool> {
        let lue = self.wda_actif() && self.wda.texte_alerte().await.is_some_and(|t| crate::wifi::demande_confiance(&t));
        if !lue && !demande {
            return Ok(false);
        }
        let d = self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
        let img = image::load_from_memory(&self.ecran.png().await?)?.to_rgb8();
        let (x, y) = crate::wifi::bouton_oui(&img).ok_or_else(|| anyhow!("« Oui » pas trouvé sur la demande de confiance"))?;
        let code = code_iphone();
        if code.is_empty() {
            bail!("l'iPhone demande de faire confiance à l'ordinateur, et la ferme n'a pas son code : accepte sur l'iPhone");
        }
        journal("demande de confiance : « Oui »");
        d.envoyer(Ordre::Poser(x, y))?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        d.envoyer(Ordre::Lever(None))?;
        tokio::time::sleep(Duration::from_millis(1800)).await;
        // pas deux codes en 10 s : des codes répétés finiraient par bloquer l'iPhone
        let reste = self.dernier_code.lock().unwrap().map(|t| Duration::from_secs(10).saturating_sub(t.elapsed()));
        if let Some(r) = reste.filter(|r| !r.is_zero()) {
            tokio::time::sleep(r + Duration::from_millis(200)).await;
        }
        // une autre alerte a pu se poser par-dessus (« Terminer de configurer l'iPhone », 4E5F60, 2026-12-24) : le code
        // ne part que devant sa demande
        let mut vu = self.pave_vide().await?;
        for _ in 0..3 {
            if vu {
                break;
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
            vu = self.pave_vide().await?;
        }
        // WDA lisait l'alerte et ne la lit plus : sa demande de code a pris la place
        if !vu && !(lue && self.wda.texte_alerte().await.is_none()) {
            bail!("« Oui » touché, mais la demande du code n'est pas à l'écran : rien n'a été tapé");
        }
        *self.dernier_code.lock().unwrap() = Some(Instant::now());
        d.envoyer(Ordre::Code(format!("\u{8}{code}")))?;
        journal("demande de confiance : code de l'iPhone tapé");
        tokio::time::sleep(Duration::from_millis(2500)).await;
        Ok(true)
    }

    /// Les apps ouvertes sont fermées avant de changer de réseau : aucune ne passe de la 4G au Wi-Fi en marche.
    async fn fermer_les_apps(&self, d: &Doigt) -> Result<usize> {
        let mut n = 0;
        for p in crate::outils::paquets_a_fermer(&*self.provider).await? {
            n += (d.fermer_app(&p).await? > 0) as usize;
        }
        Ok(n)
    }

    /// Profil posé mais réseau pas rejoint (Wi-Fi coupé au Centre de contrôle : iOS attend qu'on le choisisse) :
    /// la page Wi-Fi de Réglages, puis le réseau, trouvé par WDA à son nom.
    async fn rejoindre_wifi(&self, d: &Doigt, nom: &str) -> Result<bool> {
        for _ in 0..4 {
            if self.iphone.sur_wifi().await == Some(true) {
                return Ok(true);
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if !self.wda_actif() {
            return Ok(false);
        }
        etape_wifi("réseau pas rejoint : choisi dans Réglages › Wi-Fi");
        d.url("com.apple.Preferences", "prefs:root=WIFI").await?;
        tokio::time::sleep(Duration::from_millis(3000)).await;
        let Some((l, h)) = self.wda.taille() else { return Ok(false) };
        let arbre = self.wda.arbre(40).await?;
        let Some((x, y)) = crate::wifi::trouver(&arbre, &[nom], &["StaticText"]) else { return Ok(false) };
        d.envoyer(Ordre::Poser(x / l, y / h))?;
        tokio::time::sleep(Duration::from_millis(60)).await;
        d.envoyer(Ordre::Lever(None))?;
        for _ in 0..8 {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if self.iphone.sur_wifi().await == Some(true) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Dépose le profil Wi-Fi. iOS le refuse tant que l'iPhone est verrouillé (« L'appareil est verrouillé ») :
    /// la session le déverrouille alors avec son code, au doigt HID (sans WDA), et redépose.
    async fn deposer_profil_wifi(&self, r: &crate::wifi::Reglage, deverrouiller: bool) -> Result<()> {
        let profil = || scx_device::profil_wifi(&r.nom, &r.mdp, r.proxy.as_ref());
        let verrouille = |e: &anyhow::Error| {
            let t = format!("{e:#}").to_lowercase();
            t.contains("verrouill") || t.contains("locked")
        };
        match self.iphone.deposer_profil(profil()).await {
            Ok(()) => return Ok(()),
            Err(e) if verrouille(&e) => {}
            Err(e) => return Err(e),
        }
        if !deverrouiller {
            bail!("iPhone verrouillé : profil déposé au prochain déverrouillage");
        }
        if code_iphone().is_empty() {
            bail!("l'iPhone est verrouillé et la ferme n'a pas son code : déverrouille-le puis relance la pose");
        }
        WIFI_DEVERROUILLE.store(true, Ordering::SeqCst);
        // deux essais au plus : le premier se perd parfois sur un écran qui sort d'une longue veille ; le second
        // part d'un écran allumé (pas deux codes en 10 s : la session attend)
        // Deux façons : les boutons (réveil, Accueil ou glissé, le code), ou Réglages ouvert par son URL, qui
        // fait paraître l'invite « Ouvrir Réglages avec Touch ID / Utiliser le code », où un chiffre tapé ouvre le
        // pavé et compte. Sur le SE 4E5F60 (iOS 27), l'appui Accueil du HID allume l'écran sans jamais ouvrir le
        // code : l'URL d'abord pour les iPhone à bouton, en second essai pour les autres.
        let home = self.bouton_home.load(Ordering::Relaxed);
        for essai in 0..2 {
            etape_wifi(if essai == 0 { "iPhone verrouillé, déverrouillage avant de déposer le profil" } else { "toujours verrouillé : second essai" });
            if home == (essai == 0) {
                let d = self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
                if essai > 0 {
                    // le premier essai a pu laisser le pavé ouvert avec des chiffres : Accueil le referme
                    let _ = self.bouton("accueil").await;
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
                d.url("com.apple.Preferences", PROFILS).await?;
                tokio::time::sleep(Duration::from_millis(1500)).await;
                d.envoyer(Ordre::Code(code_iphone()))?;
            } else {
                if essai > 0 {
                    tokio::time::sleep(Duration::from_secs(10)).await; // pas deux codes en 10 s (bouton déverrouiller)
                }
                self.bouton("deverrouiller").await?;
            }
            for _ in 0..6 {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                match self.iphone.deposer_profil(profil()).await {
                    Ok(()) => return Ok(()),
                    Err(e) if verrouille(&e) => continue,
                    Err(e) => return Err(e),
                }
            }
        }
        bail!("l'iPhone reste verrouillé après le code : déverrouille-le puis relance la pose")
    }

    /// Profil déposé → installé, sans WDA : Réglages ouvert sur « VPN et gestion de l'appareil » (URL par
    /// CoreDevice), le profil téléchargé, Installer, le code, Installer, la confirmation. Doigt et clavier HID ;
    /// chaque écran est reconnu sur la capture CoreDevice avant d'y toucher (jamais d'appui à l'aveugle).
    async fn valider_profil(&self, d: &Doigt, id: &str) -> Result<()> {
        use crate::wifi::{bouton_haut_droite, carte_du_profil, fermer_alerte, installer_rouge};
        let attendre = |ms| tokio::time::sleep(Duration::from_millis(ms));
        let capture = || async { Ok::<_, anyhow::Error>(image::load_from_memory(&self.ecran.png().await?)?.to_rgb8()) };
        let toucher = |(x, y): (f64, f64)| async move {
            d.envoyer(Ordre::Poser(x, y))?;
            tokio::time::sleep(Duration::from_millis(60)).await;
            d.envoyer(Ordre::Lever(None))
        };
        let installe = || async { self.iphone.profils().await.map(|l| l.iter().any(|p| p == id)).unwrap_or(false) };
        // l'écran où ça bloque, gardé pour comprendre (dossier temporaire)
        let rate = |quoi: &str, img: &image::RgbImage| {
            let f = std::env::temp_dir().join(format!("scx-profil-{}.png", self.o.udid));
            let _ = img.save(&f);
            anyhow!("profil pas validé : {quoi} (écran gardé dans {}) : Réglages › Général › VPN et gestion de l'appareil › Installer, à la main", f.display())
        };
        etape_wifi("Réglages › VPN et gestion de l'appareil");
        d.url("com.apple.Preferences", PROFILS).await?;
        attendre(2500).await;
        // alertes par-dessus (« Profil téléchargé », « Terminer de configurer l'iPhone ») : refermées
        let mut img = capture().await?;
        for _ in 0..3 {
            let Some(p) = fermer_alerte(&img) else { break };
            toucher(p).await?;
            etape_wifi("alerte refermée");
            attendre(1200).await;
            img = capture().await?;
        }
        let deja = !self.iphone.profils().await.unwrap_or_default().is_empty();
        let carte = carte_du_profil(&img, deja).ok_or_else(|| rate("pas de profil téléchargé dans la liste", &img))?;
        etape_wifi("profil téléchargé ouvert");
        toucher(carte).await?;
        attendre(1500).await;
        let img = capture().await?;
        let p = bouton_haut_droite(&img).ok_or_else(|| rate("pas de bouton Installer sur la page du profil", &img))?;
        toucher(p).await?;
        etape_wifi("« Installer »");
        attendre(1500).await;
        if code_iphone().is_empty() {
            bail!("Réglages demande le code de l'iPhone, que la ferme ne connaît pas : valide le profil à la main");
        }
        d.envoyer(Ordre::Code(code_iphone()))?;
        etape_wifi("code de l'iPhone tapé");
        attendre(2500).await;
        // Avertissement (profil non signé) : Installer en haut à droite, puis la confirmation : Installer en rouge
        let mut confirme = false;
        for _ in 0..4 {
            let img = capture().await?;
            if let Some(p) = installer_rouge(&img) {
                toucher(p).await?;
                etape_wifi("installation confirmée");
                confirme = true;
                break;
            }
            match bouton_haut_droite(&img) {
                Some(p) => {
                    toucher(p).await?;
                    etape_wifi("« Installer »");
                }
                None => return Err(rate("écran inattendu après le code", &img)),
            }
            attendre(1500).await;
        }
        for _ in 0..6 {
            attendre(1000).await;
            if installe().await {
                // « Profil installé » : la coche en haut à droite referme la feuille
                if let Ok(img) = capture().await {
                    if let Some(p) = bouton_haut_droite(&img) {
                        toucher(p).await?;
                        attendre(600).await;
                    }
                }
                return Ok(());
            }
        }
        let img = capture().await?;
        Err(rate(if confirme { "installation confirmée, mais le profil n'apparaît pas" } else { "pas de confirmation après Installer" }, &img))
    }

    async fn installer_wifi_une_fois(&self, r: &crate::wifi::Reglage, forcer: bool) -> Result<String> {
        let nom = r.nom.as_str();
        let id = scx_device::id_profil_wifi(nom);
        let cle = format!("wifi:{}", self.o.udid);
        // déjà là, avec ce proxy (la mémoire garde son empreinte) ; sans proxy, comme avant : le profil suffit
        let deja = crate::memoire::lire(&cle).as_str() == Some(r.empreinte().as_str()) || r.proxy.is_none();
        if !forcer && deja && self.iphone.profils().await?.contains(&id) {
            crate::memoire::ecrire(&cle, json!(r.empreinte()));
            return Ok(format!("Wi-Fi {nom} : profil déjà installé"));
        }
        let d = self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
        etape_wifi("fermeture des apps ouvertes");
        self.fermer_les_apps(&d).await.context("apps pas fermées, Wi-Fi laissé tel quel")?;
        self.deposer_profil_wifi(r, true).await?;
        etape_wifi(&format!("profil « {nom} » déposé"));
        if let Err(e) = self.accepter_confiance(false).await {
            journal(&format!("{e:#}"));
        }
        let fin = self.valider_profil(&d, &id).await;
        let rejoint = match &fin {
            Ok(()) => self.rejoindre_wifi(&d, nom).await.unwrap_or(false),
            Err(_) => false,
        };
        let _ = self.bouton("accueil").await;
        fin?;
        crate::memoire::ecrire(&cle, json!(r.empreinte()));
        let suite = if rejoint { "iPhone connecté" } else { "pas encore connecté : choisis-le dans Réglages › Wi-Fi" };
        Ok(match r.proxy_lisible() {
            Some(p) => format!("Wi-Fi {nom} : profil installé (proxy {p}), {suite}"),
            None => format!("Wi-Fi {nom} : profil installé, {suite}"),
        })
    }

    /// Au démarrage : le profil Wi-Fi de la ferme, s'il manque. Sans WDA (iPhone pas encore signé), il est seulement
    /// déposé, une fois, et attend dans Réglages qu'on le valide.
    async fn wifi_auto(self: &Arc<Self>) {
        let Some(r) = crate::wifi::reglage_ferme(&self.o.udid) else { return };
        let (nom, empreinte) = (r.nom.clone(), r.empreinte());
        let cle = format!("wifi:{}", self.o.udid);
        if crate::memoire::lire(&cle).as_str() == Some(empreinte.as_str()) {
            return;
        }
        let id = scx_device::id_profil_wifi(&nom);
        match self.iphone.profils().await {
            // sans proxy, un profil déjà là suffit ; avec, il faut celui de ce proxy (empreinte notée à la pose)
            Ok(l) if l.contains(&id) && r.proxy.is_none() => {
                crate::memoire::ecrire(&cle, json!(empreinte));
                return;
            }
            Ok(_) => {}
            Err(e) => {
                journal(&format!("wifi : profils illisibles ({e:#})"));
                return;
            }
        }
        {
            // au démarrage de la session, WDA ou le doigt ne répondent pas toujours encore : trois essais espacés
            for essai in 0..3 {
                if essai > 0 {
                    tokio::time::sleep(Duration::from_secs(90)).await;
                }
                if crate::memoire::lire(&cle).as_str() == Some(empreinte.as_str()) || self.installer_wifi(false).is_err() {
                    return;
                }
                while WIFI_EN_COURS.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                match WIFI_FIN.lock().unwrap().clone() {
                    Some((true, _)) => return,
                    // à faire à la main : un nouvel essai n'y changerait rien
                    Some((false, t)) if t.contains("à la main") || t.contains("n'a pas son code") => return,
                    _ => {}
                }
            }
        }
    }

    /// Le Wi-Fi de la ferme sur cet iPhone : réglé ou non, profil noté installé, pose en cours, dernier résultat.
    pub fn etat_wifi(&self) -> serde_json::Value {
        let r = crate::wifi::reglage_ferme(&self.o.udid);
        let nom = r.as_ref().map(|r| r.nom.clone());
        let installe = r.as_ref().is_some_and(|r| crate::memoire::lire(&format!("wifi:{}", self.o.udid)).as_str() == Some(r.empreinte().as_str()));
        let fin = WIFI_FIN.lock().unwrap().clone();
        json!({
            "nom": nom,
            "installe": installe,
            "proxy": r.as_ref().and_then(|r| r.proxy_lisible()),
            "en_cours": WIFI_EN_COURS.load(Ordering::SeqCst),
            "etape": WIFI_ETAPE.lock().unwrap().clone(),
            "dernier": fin.map(|(ok, texte)| json!({"ok": ok, "texte": texte})),
        })
    }

    /// Où en est le raccourci sur cet iPhone : installé (noté avec le lien actuel de la ferme), installation en
    /// cours, et le résultat de la dernière installation de cette session. L'app le relit jusqu'à la fin.
    pub fn etat_raccourci(&self) -> serde_json::Value {
        let lien = crate::raccourci::lien_ferme();
        let installe = lien.as_deref().is_some_and(|l| crate::memoire::lire(&format!("raccourci:{}", self.o.udid)).as_str() == Some(l));
        let fin = RACCOURCI_FIN.lock().unwrap().clone();
        json!({
            "lien": lien.is_some(),
            "installe": installe,
            "en_cours": RACCOURCI_EN_COURS.load(Ordering::SeqCst),
            "dernier": fin.map(|(ok, texte)| json!({"ok": ok, "texte": texte})),
        })
    }

    async fn installer_raccourci_une_fois(&self, lien: &str) -> Result<()> {
        let d = self.doigt().ok_or_else(|| anyhow!("il faut le doigt HID de la session"))?;
        let toucher = |(x, y): (f64, f64)| -> Result<()> {
            d.envoyer(Ordre::Poser(x, y))?;
            std::thread::sleep(Duration::from_millis(80));
            d.envoyer(Ordre::Lever(None))
        };
        // juste après un (re)lancement de la ferme, WDA démarre encore : on l'attend (déverrouillage et captures)
        if self.wda_actif() {
            let debut = Instant::now();
            while !self.wda.pret(Duration::from_secs(2)).await && debut.elapsed() < Duration::from_secs(45) {
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        // capture par WDA s'il filme, sinon (ou s'il ne répond pas) par CoreDevice
        let capture = || async {
            match self.capturer().await {
                Ok(png) => Ok(png),
                Err(_) => self.ecran.png().await,
            }
        };
        // écran noir vu par WDA ou par CoreDevice (WDA peut être en pleine relance et répondre faux)
        let dormait = (self.wda_actif() && self.wda.ecran_eteint().await) || self.ecran_eteint_coredevice().await == Some(true);
        let deverrouiller = || async {
            if code_iphone().is_empty() {
                bail!("l'iPhone est verrouillé et son code n'est pas connu de la ferme : déverrouille-le d'abord");
            }
            self.bouton("deverrouiller").await?;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            Ok(())
        };
        if dormait {
            deverrouiller().await?;
        }
        let r = async {
            // Raccourcis fermé d'abord : une fiche ou une alerte laissée par un essai précédent n'est plus devant
            if let Ok(paquet) = crate::outils::chemin_app(&*self.provider, "com.apple.shortcuts").await {
                if let Ok(n) = d.fermer_app(&paquet).await {
                    if n > 0 {
                        tokio::time::sleep(Duration::from_millis(600)).await;
                    }
                }
            }
            journal("raccourci : fiche iCloud ouverte");
            if let Err(e) = d.url("com.apple.shortcuts", lien).await {
                if format!("{e:#}").contains("is not installed") {
                    bail!("l'app Raccourcis n'est pas sur cet iPhone (supprimée ?) : remets-la depuis l'App Store, puis relance");
                }
                // iOS refuse d'ouvrir Raccourcis tant que l'iPhone est verrouillé : déverrouillé, on réessaie une fois
                if !format!("{e:#}").contains("unlocked") {
                    return Err(e);
                }
                journal("raccourci : iPhone verrouillé, déverrouillage");
                deverrouiller().await?;
                d.url("com.apple.shortcuts", lien).await?;
            } else if self.wda_actif() {
                // écran verrouillé mais allumé : iOS ne refuse pas, il affiche le pavé du code et attend
                tokio::time::sleep(Duration::from_millis(1200)).await;
                if self.wda.touches_code().await.is_some() {
                    journal("raccourci : iPhone verrouillé, déverrouillage");
                    deverrouiller().await?;
                    d.url("com.apple.shortcuts", lien).await?;
                } else if self.accepter_confiance(false).await.unwrap_or(false) {
                    d.url("com.apple.shortcuts", lien).await?;
                }
            }
            // la fiche : un seul grand bouton bleu, en bas. Touché une fois immobile (la fiche monte puis charge le
            // raccourci) ; s'il est encore là ensuite, le toucher n'a pas pris : on retouche.
            let debut = Instant::now();
            let mut avant: Option<(f64, f64)> = None;
            let mut touches = 0;
            loop {
                tokio::time::sleep(Duration::from_millis(700)).await;
                let png = capture().await?;
                // déjà sur l'iPhone (installé par une autre ferme) : iOS demande « Remplacer », « Garder les deux »
                if touches > 0
                    && let Some(p) = image::load_from_memory(&png).ok().and_then(|i| crate::wifi::remplacer_rouge(&i.to_rgb8()))
                {
                    journal("raccourci : déjà là, « Remplacer »");
                    toucher(p)?;
                    tokio::time::sleep(Duration::from_millis(1300)).await;
                    avant = None;
                    continue;
                }
                let b = crate::raccourci::boutons_bleus(&png);
                let bouton = (b.len() == 1 && b[0].1 > 0.7).then(|| b[0]);
                match (bouton, avant) {
                    (Some(p), Some(q)) if (p.1 - q.1).abs() < 0.005 => {
                        if touches == 3 {
                            bail!("« Ajouter ce raccourci » touché 3 fois sans effet");
                        }
                        journal("raccourci : « Ajouter ce raccourci »");
                        toucher(p)?;
                        touches += 1;
                        avant = None;
                        tokio::time::sleep(Duration::from_millis(1300)).await;
                        continue;
                    }
                    (None, _) if touches > 0 => break,
                    _ => {}
                }
                avant = bouton;
                if debut.elapsed() > Duration::from_secs(25) {
                    bail!("la fiche du raccourci ne s'est pas affichée : 4G trop faible le plus souvent, mets l'iPhone sur un Wi-Fi puis réessaie (sinon, lien iCloud à refaire)");
                }
            }
            tokio::time::sleep(Duration::from_millis(2500)).await;
            // premier lancement : iOS demande l'accès au presse-papiers, « Toujours autoriser » (le dernier bouton)
            tokio::select! {
                // juste après l'ajout, le premier lancement se perd parfois : un second suffit (5 iPhones, 2026-12-16)
                r = async {
                    if let Err(e) = crate::raccourci::executer(&self.iphone, &d, "etat").await {
                        journal(&format!("raccourci : {e:#} ; second essai"));
                        crate::raccourci::executer(&self.iphone, &d, "etat").await?;
                    }
                    Ok(())
                } => r,
                _ = async {
                    loop {
                        tokio::time::sleep(Duration::from_millis(800)).await;
                        if let Ok(png) = capture().await {
                            let b = crate::raccourci::boutons_bleus(&png);
                            if b.len() >= 2 {
                                journal("raccourci : accès au presse-papiers, « Toujours autoriser »");
                                let _ = toucher(b[b.len() - 1]);
                                tokio::time::sleep(Duration::from_millis(1500)).await;
                            }
                        }
                    }
                } => unreachable!(),
            }
        }
        .await;
        if dormait {
            let _ = self.rendormir().await;
        }
        r
    }

    /// L'app ios-scrcpy de l'iPhone suit celle de la ferme, dans tous les modes vidéo (avant, seul un lancement de WDA
    /// la remplaçait) : vérifiée toutes les 5 min, posée quand personne ne se sert de l'iPhone, un à la fois.
    async fn garder_app_a_jour(self: Arc<Self>) {
        tokio::time::sleep(Duration::from_secs(45)).await;
        let mut rate: Option<Instant> = None;
        loop {
            let libre = || {
                let (regardee, _) = regards(&self.pages_vues.lock().unwrap(), self.diffuseur.spectateurs());
                let recente = self.derniere_activite.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(120));
                !regardee && !recente && !self.toucher.en_main() && self.occupe.load(Ordering::Relaxed) == 0
            };
            if rate.is_none_or(|t| t.elapsed() > Duration::from_secs(3600))
                && crate::installation::a_mettre_a_jour(&self.o.udid, self.o.ipa_wda.as_deref())
                && libre()
                && self.iphone.sur_wifi().await != Some(false)
                && crate::installation::prendre_verrou_maj()
            {
                rate = Some(Instant::now()); // réussie, il n'y aura plus rien à faire ; sinon, nouvel essai dans une heure
                journal("app ios-scrcpy de l'iPhone pas à jour : remplacée");
                let _ = self.maj_wda();
            }
            tokio::time::sleep(Duration::from_secs(300)).await;
        }
    }

    /// « Mettre à jour WDA » (clic droit) : WDA arrêté, le WDA signé de la ferme installé par-dessus (même s'il
    /// semblait à jour), puis relancé s'il tournait. Lancé à part (installation et relance dépassent la minute que
    /// la ferme accorde à un outil) ; l'avancement passe par le journal et l'image. Refusé, l'ancien WDA reste.
    pub fn maj_wda(self: &Arc<Self>) -> Result<&'static str> {
        static EN_COURS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if EN_COURS.swap(true, Ordering::SeqCst) {
            return Ok("Mise à jour de WDA déjà en cours");
        }
        let s = self.clone();
        tokio::spawn(async move {
            let r = async {
                let actif = s.wda_actif();
                if s.iphone.sur_wifi().await == Some(false) {
                    bail!("connecte d'abord l'iPhone à un Wi-Fi (iOS doit joindre Apple pour ouvrir la nouvelle app)");
                }
                {
                    let _r = s.relance.lock().await;
                    if let Some(h) = s.runner.lock().await.take() {
                        h.abort();
                    }
                    crate::garde::arreter(&s.o.udid);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    crate::installation::verifier_wda_installe(&s.iphone, &*s.provider, s.o.bundle.as_deref(), s.o.ipa_wda.as_deref(), true, |m| {
                        journal(m);
                        s.diffuseur.annoncer(m, 0);
                    })
                    .await?;
                }
                if actif {
                    s.relancer_wda().await?;
                }
                let _ = std::fs::remove_file(crate::installation::verrou_maj());
                anyhow::Ok(actif)
            }
            .await;
            let texte = match &r {
                Ok(true) => "WDA mis à jour et relancé".to_owned(),
                Ok(false) => "WDA mis à jour (il servira au prochain lancement)".to_owned(),
                Err(e) => format!("WDA pas mis à jour : {e:#}"),
            };
            journal(&texte);
            s.diffuseur.annoncer(&texte, 0);
            // refusé alors que WDA tournait : l'ancien est relancé
            if r.is_err() && s.wda_actif() && !s.wda.pret(Duration::from_secs(3)).await {
                let _ = s.relancer_wda().await;
            }
            EN_COURS.store(false, Ordering::SeqCst);
        });
        Ok("Mise à jour de WDA lancée : l'iPhone affiche l'avancement")
    }

    /// WDA arrêté (app quittée sur l'iPhone, XCTest tué par iOS) : relancé, puis le doigt refait.
    pub async fn relancer_wda(&self) -> Result<()> {
        // une relance réussie il y a moins de 20 s, WDA qui répond : celle-ci attendait son tour (WDA muet pendant
        // une mise à jour) et tuerait le WDA tout neuf
        static DERNIERE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
        let _r = self.relance.lock().await;
        if DERNIERE.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_secs(20)) && self.wda.pret(Duration::from_secs(2)).await {
            journal("WDA vient d'être relancé et répond : pas de nouvelle relance");
            return Ok(());
        }
        let r = self.relancer_wda_sous_verrou().await;
        if r.is_ok() {
            *DERNIERE.lock().unwrap() = Some(Instant::now());
        }
        r
    }

    async fn relancer_wda_sous_verrou(&self) -> Result<()> {
        if let Some(h) = self.runner.lock().await.take() {
            h.abort();
        }
        crate::garde::arreter(&self.o.udid);
        // un testeur relancé aussitôt après la mort du précédent était tué à son tour ~6 s plus tard
        tokio::time::sleep(Duration::from_secs(2)).await;
        self.demarrer_wda().await?;
        if self.video_wda() {
            let ips = self.cadence_du_moment();
            let _ = self.wda.reglages_video(ips, self.o.qualite, self.echelle).await;
        }
        let _ = self.refaire_doigt().await;
        self.diffuseur.demander(Demande::Clef);
        Ok(())
    }

    async fn surveiller(self: Arc<Self>) {
        let mut muet = 0u32;
        let mut tour = 0u64;
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            tour += 1;
            if self.redemarrage.lock().unwrap().is_some() {
                continue; // l'iPhone est éteint : la session repartira toute seule
            }
            if !self.o.lecture_seule && self.doigt().is_none() {
                match self.refaire_doigt().await {
                    Ok(()) => self.diffuseur.annoncer("doigt HID refait", 3),
                    Err(e) => journal(&format!("doigt HID pas encore refait : {e:#}")),
                }
            }
            if !self.wda_actif() {
                continue;
            }
            if self.occupe.load(Ordering::Relaxed) > 0 {
                muet = 0; // WDA travaille pour nous : son silence ne veut rien dire
                continue;
            }
            // Carte Apple Pay sortie (double appui sur le bouton latéral) : retour à l'écran d'accueil. Seulement cet
            // écran-là (PassbookUIService), jamais l'app Cartes ouverte exprès (com.apple.Passbook).
            if tour % 3 == 0
                && let Ok(v) = self.wda.appel("GET", "/wda/activeAppInfo", None, Duration::from_secs(3)).await
                && v["value"]["bundleId"].as_str() == Some("com.apple.PassbookUIService")
            {
                journal("carte Apple Pay sortie : retour à l'écran d'accueil");
                let _ = self.wda.session("POST", "/wda/pressButton", Some(&json!({"name": "home"}))).await;
            }
            let douteux = self.wda_douteux.load(Ordering::Relaxed);
            if muet == 0 && tour % 5 != 0 && !douteux {
                continue;
            }
            if self.wda.pret(Duration::from_secs(5)).await {
                muet = 0;
                self.wda_douteux.store(false, Ordering::Relaxed);
                continue;
            }
            muet += 1;
            // WDA peut être seulement occupé (arbre d'une page lourde pendant une macro) : ~30 s avant de relancer
            if muet < 5 && !douteux {
                continue;
            }
            self.wda_douteux.store(false, Ordering::Relaxed);
            journal(&format!("WDA muet depuis ~{} s", muet * 7));
            self.diffuseur.annoncer("WDA s'est arrêté (app WDA quittée sur l'iPhone ?) : relance…", 0);
            match self.relancer_wda().await {
                Ok(()) => {
                    self.diffuseur.annoncer("WDA relancé", 3);
                    muet = 0;
                }
                Err(e) => {
                    self.diffuseur.annoncer(&format!("WDA ne repart pas ({e:#}) : nouvel essai dans 5 s"), 0);
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
    }

    /// Redémarre l'iPhone ; la session attend son retour et repart sur le même port, avec la même adresse (V1).
    pub async fn redemarrer(self: &Arc<Self>) -> Result<String> {
        *self.redemarrage.lock().unwrap() = Some("redémarrage en cours".into());
        if let Err(e) = crate::outils::redemarrer(&*self.provider).await {
            *self.redemarrage.lock().unwrap() = None;
            return Err(e);
        }
        self.diffuseur.annoncer("L'iPhone redémarre, retour dans une à deux minutes…", 0);
        tokio::spawn(self.clone().revenir_apres_redemarrage());
        Ok("L'iPhone redémarre".into())
    }

    async fn revenir_apres_redemarrage(self: Arc<Self>) {
        let udid = self.o.udid.clone();
        let id = self.iphone.id_usb;
        // il s'éteint (60 s au plus), puis revient (5 min au plus)
        let fin = Instant::now() + Duration::from_secs(60);
        while Instant::now() < fin && crate::developpeur::retrouver(&udid).await.is_some_and(|i| i.id_usb == id) {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let fin = Instant::now() + Duration::from_secs(300);
        let mut iphone = None;
        while Instant::now() < fin {
            if let Some(i) = crate::developpeur::retrouver(&udid).await.filter(|i| i.id_usb != id) {
                iphone = Some(i);
                break;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        tokio::time::sleep(Duration::from_secs(5)).await; // lockdown répond avant que l'iPhone accepte l'image
        // iOS refuse l'image tant que l'iPhone n'a pas été déverrouillé une fois, et sans image pas de doigt pour
        // taper le code : un iPhone qui a un code demande une personne à ce moment-là.
        let fin = Instant::now() + Duration::from_secs(1800);
        let images = chemin_maison(&self.o.images);
        while Instant::now() < fin {
            // relu par usbmuxd à chaque tour : il a pu être rebranché
            let i = match iphone.take() {
                Some(i) => Some(i),
                None => crate::developpeur::retrouver(&udid).await,
            };
            if let Some(i) = i
                && i.monter_image(&images).await.is_ok()
            {
                break;
            }
            *self.redemarrage.lock().unwrap() = Some(crate::developpeur::RAISON_BFU.into());
            journal(crate::developpeur::MESSAGE_BFU);
            self.diffuseur.annoncer(crate::developpeur::MESSAGE_BFU, 0);
            crate::developpeur::ouvert_ou(&udid, Duration::from_secs(10)).await;
        }
        self.fermer().await;
        // la même commande, sur le même port et avec le même jeton (la dernière valeur l'emporte)
        let mut args: Vec<String> = std::env::args().skip(1).collect();
        args.extend(["--port".into(), self.port.load(Ordering::Relaxed).to_string()]);
        args.extend(["--video".into(), self.video()]); // le mode d'une bascule faite depuis le lancement
        if let Some(j) = &self.jeton {
            args.push(format!("--jeton={j}"));
        }
        journal("iPhone revenu : la session repart");
        reexecuter(args);
    }

    pub async fn infos(&self) -> Result<Value> {
        crate::outils::infos(&*self.provider).await
    }

    pub async fn fermer(&self) {
        self.ecrire_activite();
        if self.o.verrouiller_a_la_fin {
            let _ = tokio::time::timeout(Duration::from_secs(10), self.rendormir()).await;
        }
        // la recopie CoreDevice arrêtée : sinon l'iPhone reste « observé », pastille allumée, appareil photo bloqué
        if self.media_ouvert.load(Ordering::Relaxed) {
            coredevice::arreter_tout(&*self.provider).await;
        }
        if self.video_wda() {
            let _ = self.wda.reglages_video(10, 25, 100).await; // réglages par défaut de WDA
        }
        if !self.wda_actif() {
            return;
        }
        if !self.o.garder_wda {
            self.wda.fermer_session().await;
            if let Some(h) = self.runner.lock().await.take() {
                h.abort();
            }
            crate::garde::arreter(&self.o.udid); // un WDA gardé par une session d'avant
        } else if let Some(h) = self.runner.lock().await.take() {
            // le testeur doit survivre à la session : sa poignée n'est pas abandonnée
            std::mem::forget(h);
        }
    }
}

/// Remplace ce processus par la même session (Unix) ; ailleurs, la quitte (la ferme la relance).
fn reexecuter(args: Vec<String>) -> ! {
    #[cfg(unix)]
    if let Ok(exe) = std::env::current_exe() {
        use std::os::unix::process::CommandExt;
        let e = std::process::Command::new(exe).args(args).exec();
        journal(&format!("relance impossible : {e}"));
    }
    #[cfg(not(unix))]
    let _ = args;
    std::process::exit(0)
}

pub struct Occupe<'a>(&'a std::sync::atomic::AtomicU32);

impl Drop for Occupe<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn jour_local() -> String {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let jours = s.div_euclid(86400);
    // date civile depuis le nombre de jours (algorithme de H. Hinnant)
    let z = jours + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

fn jeton_hasard() -> String {
    let mut o = [0u8; 9];
    let _ = getrandom::fill(&mut o);
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(o)
}

/// Démarre la session et sert sa page jusqu'à l'arrêt (Ctrl+C, SIGTERM de la ferme).
pub async fn lancer(mut o: Options) -> Result<()> {
    match o.video.as_str() {
        // captures : la cadence (~1 i/s) est choisie en branchant la source, o.ips reste celle de WDA (bascules)
        "wda" | "coredevice" | "captures" => {}
        autre => bail!("la session Rust fait --video wda, coredevice ou captures ; « {autre} » reste dans ios_scrcpy.py"),
    }
    let video_wda = o.video == "wda";
    journal(&format!("=== session scx {} · {} {} · vidéo {} · {} i/s, qualité {} · le {} ===", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH, o.video, o.ips, o.qualite, jour_local()));
    let local = matches!(o.ecoute.as_str(), "127.0.0.1" | "localhost");
    if !local && o.jeton.is_none() && !o.sans_jeton {
        o.jeton = Some(jeton_hasard());
    }
    if o.jeton_equipe.is_some() && o.jeton.is_none() {
        o.jeton = Some(jeton_hasard()); // deux rôles : le propriétaire a forcément le sien
    }
    // les médias à importer sont vérifiés avant de toucher l'iPhone
    let importer = if o.importer.is_empty() { None } else { Some(crate::photos::medias_a_importer(&o.importer)?) };
    if importer.is_some() && !video_wda {
        bail!("--importer passe par WDA : lance-le avec --video wda");
    }
    // l'iPhone (il peut arriver quelques secondes après le lancement : relance USB, branchement)
    let mut iphone = None;
    for _ in 0..20 {
        if let Ok(l) = scx_device::lister().await
            && let Some(i) = l.into_iter().find(|i| i.udid == o.udid)
        {
            iphone = Some(i);
            break;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let iphone = iphone.ok_or_else(|| anyhow!("iPhone {} pas branché", o.udid))?;
    // sans mode développeur, ni image, ni WDA : activé (iPhone sans code) ou montré dans Réglages
    let iphone = crate::developpeur::assurer_mode_developpeur(iphone).await?;
    let provider = iphone.provider();
    // sans image développeur, ni doigt, ni code tapé sur un iPhone verrouillé
    match iphone.monter_image(&chemin_maison(&o.images)).await {
        Ok(true) => journal("image développeur montée"),
        Ok(false) => {}
        // avant le premier déverrouillage (redémarré), rien ne marchera par USB : on le dit tout de suite
        // verrouillé : sur certains iOS la liste des images se refuse même hors redémarrage. Vrai redémarrage
        // (avant le premier déverrouillage) seulement si le tunnel CoreDevice se refuse aussi ; sinon on continue.
        Err(e) if crate::developpeur::signe_bfu(&format!("{e:#} {e:?}")) => match crate::doigt::tunnel(&*provider).await {
            Ok(_) => journal("image développeur : vérification refusée (iPhone verrouillé), elle reste montée depuis la dernière fois"),
            Err(t) if crate::developpeur::signe_bfu(&format!("{t:#} {t:?}")) => {
                // WDA encore vivant : pas redémarré, iOS a seulement fermé l'USB d'un iPhone verrouillé
                match crate::rouvrir::par_wda(&provider, &o.udid).await {
                    Ok(()) => journal("iPhone déverrouillé par WDA : iOS refusait l'USB tant qu'il était verrouillé"),
                    Err(e) => {
                        journal(&format!("{e:#}"));
                        crate::developpeur::attendre_le_code(&*provider).await?;
                        // redémarré entre-temps : l'image n'y est plus
                        match iphone.monter_image(&chemin_maison(&o.images)).await {
                            Ok(true) => journal("image développeur montée"),
                            Ok(false) => {}
                            Err(e) if crate::developpeur::image_verrouillee(&e) => crate::developpeur::attendre_image(&iphone, &chemin_maison(&o.images)).await?,
                            Err(e) => journal(&format!("image développeur : {e:#}")),
                        }
                    }
                }
            }
            Err(t) => journal(&format!("image développeur : {e:#} ; tunnel : {t:#}")),
        },
        // l'USB répond, l'image se refuse : iPhone verrouillé. Absente (redémarré), on attend qu'il soit ouvert ; sinon
        // seule la liste s'est refusée et l'image de la dernière fois sert encore
        Err(e) if crate::developpeur::image_verrouillee(&e) => match crate::doigt::tunnel(&*provider).await {
            Ok(t) if t.a_l_image() => journal("image développeur : vérification refusée (iPhone verrouillé), elle reste montée depuis la dernière fois"),
            _ => crate::developpeur::attendre_image(&iphone, &chemin_maison(&o.images)).await?,
        },
        // fichiers absents de la machine : rien ne marchera, on le dit au lieu d'échouer plus loin sans raison claire
        Err(e) if !scx_device::image_presente(&chemin_maison(&o.images)) => bail!("{e:#}"),
        Err(e) => journal(&format!("image développeur : {e:#}")),
    }
    let (diffuseur, demandes) = Diffuseur::nouveau();
    let wda = Wda::nouveau(provider.clone());
    let activite: Value = std::fs::read(dossier_config().join(format!("activite-{}.json", o.udid)))
        .ok()
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or(json!({}));
    let echelle = o.echelle.unwrap_or(if o.h264 { 100 } else { 75 });
    let s = Arc::new(Session {
        iphone,
        provider: provider.clone(),
        wda,
        diffuseur: diffuseur.clone(),
        doigt: Mutex::new(None),
        titre: String::new(),
        echelle,
        dernier_code: Mutex::new(None),
        touches_invisibles: AtomicBool::new(false),
        bouton_home: AtomicBool::new(false),
        touch_id: AtomicBool::new(false),
        wda_vu: Mutex::new((None, false)),
        derniere_activite: Mutex::new(None),
        toucher: Default::default(),
        pages_vues: Mutex::new(HashMap::new()),
        pleine: AtomicBool::new(true),
        cartes_seules: AtomicBool::new(false),
        runner: tokio::sync::Mutex::new(None),
        wda_douteux: Arc::new(AtomicBool::new(false)),
        occupe: std::sync::atomic::AtomicU32::new(0),
        relance: tokio::sync::Mutex::new(()),
        jeton: o.jeton.clone(),
        jeton_equipe: o.jeton_equipe.clone(),
        activite: Mutex::new(activite),
        maitre: crate::maitre::Maitre::default(),
        redemarrage: Mutex::new(None),
        port: std::sync::atomic::AtomicU16::new(o.port),
        ips: std::sync::atomic::AtomicU32::new(o.ips),
        ips_cache: std::sync::atomic::AtomicU32::new(o.ips_cache),
        wda_actif: AtomicBool::new(video_wda),
        ecran: Arc::new(Ecran::nouveau(provider.clone())),
        // en mode coredevice, le son est ouvert d'abord et gardé (Xcode appaire vidéo et son) ; sinon à la demande
        son: Son::nouveau(provider.clone(), o.video == "coredevice", |t| journal(&t)),
        media_ouvert: AtomicBool::new(o.video == "coredevice"),
        video: Mutex::new(o.video.clone()),
        code_au_depart: Arc::new(AtomicBool::new(false)),
        source: Mutex::new(None),
        bascule: tokio::sync::Mutex::new(()),
        o: o.clone(),
    });
    // iOS 27 et plus : les touches du code sont invisibles pour WDA, on le sait dès le départ
    let fiche = s.iphone.infos().await.ok();
    if let Some(i) = &fiche {
        s.bouton_home.store(a_bouton_home(&i.modele), Ordering::Relaxed);
    }
    if let Some(i) = &fiche
        && i.ios.split('.').next().and_then(|v| v.parse::<u32>().ok()).is_some_and(|v| v >= 27)
    {
        s.touches_invisibles.store(true, Ordering::Relaxed);
    }
    if o.video == "coredevice" {
        coredevice::verifier(&*provider).await?;
    }
    if video_wda {
        // 1. le doigt d'abord (le code peut être demandé pour autoriser XCTest), 2. WDA, 3. le doigt refait
        if !o.lecture_seule
            && let Err(e) = s.refaire_doigt().await
        {
            journal(&format!("doigt HID pas prêt avant WDA : {e:#}"));
        }
        s.demarrer_wda().await?;
    }
    // hors mode wda, WDA (--avec-wda) ne part qu'après la première image, et le doigt est refait derrière lui
    s.refaire_doigt().await.context("doigt HID")?;
    journal("doigt HID prêt");
    // le nom donné à l'iPhone (Réglages › Général › Informations), comme la session Python
    let titre = match (o.titre.clone(), fiche.map(|i| i.nom).filter(|n| !n.is_empty())) {
        (Some(t), _) | (None, Some(t)) => t,
        (None, None) if video_wda => s.wda.nom().await,
        (None, None) => format!("iPhone {}", &o.udid[o.udid.len().saturating_sub(6)..]),
    };
    // SAFETY de logique : le titre est fixé une fois, avant que le serveur ne le lise
    let s = {
        let mut s = Arc::try_unwrap(s).map_err(|_| anyhow!("session partagée trop tôt"))?;
        s.titre = titre.clone();
        Arc::new(s)
    };
    if let Some(chemins) = importer {
        // comme la V1 (--importer) : les médias dans la pellicule, puis on quitte
        let r = {
            let _occupe = s.occuper();
            crate::photos::importer_dans_photos(&s.wda, &*provider, &chemins, |_, m| println!("{m}")).await
        };
        s.fermer().await;
        return r.map(|_| ()).context("Import dans Photos");
    }
    if let Some(l) = &o.suiveurs {
        s.maitre.regler(&l.split(',').filter(|a| !a.trim().is_empty()).map(crate::maitre::adresse_session).collect::<Vec<_>>());
    }
    s.brancher_source(&o.video, demandes).await;
    if !video_wda && o.avec_wda {
        tokio::spawn(s.clone().wda_apres_premiere_image());
    } else if !video_wda {
        // passé du mode wda à un autre : le WDA laissé à son gardien par la session d'avant n'a plus rien à faire,
        // et son runner resté seul sur l'iPhone (le gardien tué ne l'arrête pas) est fermé par CoreDevice
        crate::garde::arreter(&o.udid);
        tokio::spawn(s.clone().fermer_wda_orphelin());
    }
    tokio::spawn(s.clone().surveiller());
    if !o.lecture_seule {
        tokio::spawn(s.clone().garder_app_a_jour());
    }
    // ouvert ou non, on ne le sait pas encore : la ferme le verrouillera au repos
    s.toucher.utilise();
    tokio::spawn(crate::toucher::suivre(s.provider.clone(), s.toucher.clone()));
    {
        let s = s.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if s.diffuseur.spectateurs().2 > 0 {
                    s.noter("secondes", "proprietaire", 30);
                }
                s.ecrire_activite();
            }
        });
    }
    let quoi = match o.video.as_str() {
        "wda" if o.h264 => "vidéo WDA (H.264 encodé par l'iPhone)",
        "wda" => "vidéo WDA (MJPEG)",
        "coredevice" => "vidéo CoreDevice (HEVC du service d'affichage)",
        _ => "captures CoreDevice (~1 i/s)",
    };
    println!("{titre} : {quoi}, contrôle HID. Session Rust.");
    let (ecouteur, port) = crate::serveur::ecouter(&o.ecoute, o.port).await?;
    s.port.store(port, Ordering::Relaxed);
    if !local {
        println!("Ouvert au réseau sur le port {port}");
    }
    println!("http://127.0.0.1:{port}/  (Ctrl+C pour quitter)");
    let serveur = tokio::spawn(crate::serveur::servir(ecouteur, s.clone()));
    // Wi-Fi de base de la ferme : posé une fois par iPhone, peu après le démarrage (WDA prêt)
    {
        let s = s.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            s.wifi_auto().await;
        });
    }
    // arrêt propre : demandé par la ferme, ou Ctrl+C
    tokio::select! {
        r = scx_device::systeme::arret_demande() => r?,
        r = serveur => { if let Ok(Err(e)) = r { journal(&format!("serveur arrêté : {e:#}")); } }
    }
    s.fermer().await;
    journal("Fermé.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(flatten)]
        o: super::Options,
    }

    /// La ligne de commande que la ferme passe à une session (options répétées comprises)
    #[test]
    fn options_de_la_ferme() {
        let c = Cli::try_parse_from([
            "scx", "-u", "UDID", "--sans-fenetre", "--ecoute", "0.0.0.0", "--port", "8703", "--jeton", "j", "--video", "wda",
            "--bundle", "b", "--tunnel-port", "60105", "--garder-wda", "--verrouiller-a-la-fin", "--h264", "--ips-cache", "1",
            "--echelle-cache", "10", "--debit-cache", "1.5", "--port-wda", "8103", "--port-video", "9103", "--video", "wda",
        ])
        .expect("options acceptées");
        assert_eq!(c.o.port, 8703);
        assert_eq!(c.o.echelle_cache, Some(10));
        assert!(c.o.garder_wda && c.o.h264);
    }
}

/// iPhone à bouton home et Touch ID, d'après son ProductType : 5s à 8 Plus, SE 1re, 2e et 3e génération
/// (iPhone10,3 et 10,6 sont des iPhone X).
pub fn a_bouton_home(modele: &str) -> bool {
    let Some((maj, min)) = modele.strip_prefix("iPhone").and_then(|m| m.split_once(',')) else { return false };
    let (Ok(maj), Ok(min)) = (maj.parse::<u32>(), min.parse::<u32>()) else { return false };
    match maj {
        6..=9 => true,
        10 => !matches!(min, 3 | 6),
        12 => min == 8,
        14 => min == 6,
        _ => false,
    }
}

#[cfg(test)]
mod essais_bouton_home {
    #[test]
    fn modeles() {
        for m in ["iPhone14,6", "iPhone12,8", "iPhone10,4", "iPhone9,3", "iPhone8,4"] {
            assert!(super::a_bouton_home(m), "{m}");
        }
        for m in ["iPhone10,3", "iPhone13,1", "iPhone14,7", "iPhone11,8", "iPad7,5", ""] {
            assert!(!super::a_bouton_home(m), "{m}");
        }
    }
}

#[cfg(test)]
mod essais_regards {
    use super::*;

    #[test]
    fn page_cachee_ou_perdue_ne_regarde_pas() {
        let page = |vue, carte, age| PageVue { vue, carte, a: Instant::now().checked_sub(Duration::from_secs(age)).unwrap() };
        let pages = |l: &[PageVue]| l.iter().enumerate().map(|(i, p)| (i.to_string(), *p)).collect::<HashMap<_, _>>();
        // connectées mais cachées : personne ne regarde
        assert_eq!(regards(&pages(&[page(false, true, 5), page(false, false, 5)]), (true, 1, 2)), (false, 0));
        assert_eq!(regards(&pages(&[page(true, true, 5), page(false, false, 5)]), (true, 1, 2)), (false, 1));
        assert_eq!(regards(&pages(&[page(true, false, 5)]), (true, 0, 1)), (true, 0));
        // affichée, mais sans nouvelles : partie sans prévenir
        assert_eq!(regards(&pages(&[page(true, false, 120), page(false, true, 5)]), (false, 1, 1)), (false, 0));
        // plus aucune connexion : une page oubliée ne compte pas
        assert_eq!(regards(&pages(&[page(true, false, 1)]), (false, 0, 0)), (false, 0));
        // clients qui ne disent rien d'eux : les connexions, comme avant
        assert_eq!(regards(&pages(&[]), (true, 2, 3)), (true, 2));
        assert_eq!(regards(&pages(&[page(false, true, 5)]), (true, 1, 2)), (true, 0));
    }
}

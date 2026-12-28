//! Chef de ferme : garde chaque iPhone de `ferme.json` en service.
//!
//! Mêmes règles que le chef Python (`ios_scrcpy.py --ferme`), dont il reprend le fichier, les journaux et l'API :
//! un démarrage à la fois (sinon les iPhones se croient près d'un terminal de paiement et ouvrent Apple Pay),
//! relances espacées, tolérance quand l'USB clignote, verrouillage au repos, adoption des iPhones branchés.
//! Chaque iPhone a sa session : `scx session` (moteur « rust », sans Python ni go-ios) pour les modes vidéo de
//! [`MODES_RUST`], sinon ios_scrcpy.py (moteur « python », la V1). Le chef, lui, est un seul processus avec une
//! tâche par iPhone ; Python, ios_scrcpy.py et go-ios ne sont demandés que si au moins une session Python tourne.

mod processus;
mod proxy4g;
mod setup;
mod adoption;
mod site;
mod https;
mod livree;
mod mesures;
mod signature;
mod tunnel;
mod vpn;
mod sans_fil;
mod usb;
pub mod http;
#[cfg(test)]
mod essais;

/// Lecture d'un écran d'iPhone, pour les essais (exemple « lire_ecran »).
pub use setup::lire_capture;

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::process::Child;
use tokio::sync::Notify;

/// s : pas prête après ça, on relance
const PRET_MAX: Duration = Duration::from_secs(45);
/// s : en panne (santé mauvaise ou injoignable) pendant ça, on relance
const MUET_MAX: Duration = Duration::from_secs(45);
/// s : absent de l'USB moins longtemps qu'un clignotement ne compte pas
/// Avec « oublier_debranches » : absent de l'USB depuis ce temps, l'iPhone est retiré de la ferme.
const OUBLI_DEBRANCHE: Duration = Duration::from_secs(600);
const GRACE_USB: Duration = Duration::from_secs(10);
/// s : avant de relancer après 1, 2, 3, 4+ échecs d'affilée
const ATTENTES: [u64; 4] = [0, 15, 30, 60];
/// « Garder déverrouillé » abandonne après ces ouvertures ratées de suite.
const ESSAIS_OUVERTURE: u32 = 2;
/// s : une session qui tient ça remet les compteurs à zéro
const STABLE: Duration = Duration::from_secs(180);
/// s : arrêt demandé poliment, puis le groupe est tué
const ARRET_MAX: Duration = Duration::from_secs(15);
/// Début de la ligne écrite par la session qui attend le code (scx-session, developpeur.rs `ATTEND_CODE`).
const ATTEND_CODE: &str = "attend le code tapé à la main";
const CODE_ACCEPTE: &str = "code tapé, iOS accepte";
const DEVERROUILLE_LE: &str = "déverrouille-le une fois avec le code : il repart aussitôt";

/// Où trouver les programmes de la ferme. `python` et `script` ne servent qu'aux sessions Python (V1).
pub struct Reglages {
    pub config: PathBuf,
    pub python: PathBuf,
    pub script: PathBuf,
    /// Image développeur (Image.dmg, Image.trustcache, BuildManifest.plist) pour les iPhones adoptés
    pub images: PathBuf,
    /// WDA signé que les sessions installent sur un iPhone qui ne l'a pas ; re-signé quand un iPhone y manque
    pub ipa_wda: PathBuf,
    pub ecoute_api: String,
    pub port_api: u16,
    pub jeton_api: String,
}

pub struct Chef {
    /// Démarrages demandés par la personne (changement de mode…) qui attendent : les relances après panne leur cèdent la place.
    prioritaires: std::sync::atomic::AtomicUsize,
    reglages: Reglages,
    dossier_journaux: PathBuf,
    fichier_jetons: PathBuf,
    journal_ferme: PathBuf,
    jetons: Mutex<HashMap<String, String>>,
    options: Mutex<Vec<String>>,
    /// « moteur » de ferme.json : « python » (ios_scrcpy.py) ou « rust » (`scx session`) ; absent : rust pour les
    /// modes de MODES_RUST, python pour les autres. Un téléphone peut avoir le sien (voir moteur_pour).
    moteur: Option<String>,
    /// Programme lancé pour les sessions Rust (`<programme> session …`) : « scx » de ferme.json, sinon ce programme.
    programme_rust: PathBuf,
    /// Tunnels go-ios lancés par la ferme pour les sessions Python (port d'information → processus), et leur état
    /// pour l'app.
    tunnels: tokio::sync::Mutex<HashMap<u16, Child>>,
    etat_tunnels: Mutex<HashMap<u16, Value>>,
    /// « tunnel_go_ios »: false dans ferme.json : la ferme ne lance jamais de tunnel (service ios-tunnel à part).
    tunnel_auto: bool,
    /// Chemin de go-ios (« go_ios » de ferme.json), sinon cherché à côté du script puis dans le PATH.
    go_ios: Option<PathBuf>,
    fichier_code: Option<PathBuf>,
    ecoute_sessions: String,
    hote_public: String,
    /// Adresse de la version web de l'app (« site » de ferme.json, {hote} remplacé), sans le jeton
    site: Option<String>,
    modele_url: String,
    /// « https » de ferme.json : écart entre un port et son adresse https (Tailscale Serve), ex. 1000
    pub https: Option<u16>,
    deverrouiller: bool,
    verrouiller_au_repos: bool,
    /// Délai sans personne avant de reverrouiller (0 : jamais), réglable depuis l'app
    repos: Mutex<Duration>,
    /// Relance USB automatique d'un iPhone qui se décharge alors qu'il est branché : (active, seuil en %)
    pub(crate) relance_decharge: Mutex<(bool, f64)>,
    ecart: Duration,
    /// Une seule place pour démarrer ; la valeur est l'heure où elle a été libérée.
    /// Démarrages en même temps (« demarrages_ensemble » de ferme.json). Tous par défaut depuis la 2.1.45 : un par un,
    /// chaque iPhone qu'iOS refuse faisait attendre les autres (hub rebranché, 22 iPhones, 2026-12-17).
    ensemble: usize,
    places: tokio::sync::Semaphore,
    /// fin du dernier démarrage : l'écart n'est gardé que pour « un à la fois »
    liberee: Mutex<Option<Instant>>,
    /// port choisi un iPhone à la fois, sinon deux prendraient le même port libre
    choix_port: Mutex<()>,
    en_file: Mutex<Vec<String>>,
    evenements: Mutex<VecDeque<Value>>,
    /// Les iPhones vus par usbmuxd (clés sans tirets), None si usbmuxd ne répond pas.
    branches: Mutex<Option<HashSet<String>>>,
    /// Numéro usbmuxd de chaque iPhone branché : s'il change, l'iPhone a été rebranché entre deux coups d'œil.
    ids_usb: Mutex<HashMap<String, u32>>,
    telephones: Mutex<Vec<Arc<Telephone>>>,
    ignorer: Mutex<HashSet<String>>,
    /// Adoption au clic (« adopter_nouveaux » : "demander") : un iPhone branché attend l'accord de la personne
    /// (bouton de l'app) avant toute action dessus. Pour un Mac personnel, où peut être branché son iPhone à soi.
    demander_accord: bool,
    acceptes: Mutex<HashSet<String>>,
    /// Nouveaux iPhones : clé → {texte, nom, modele, ios, etapes: [{titre, heure}]}
    adoptions: Mutex<HashMap<String, Value>>,
    /// Image par défaut choisie dans l'app (« video » de ferme.json) : passe devant les options de la ferme
    video_ferme: Mutex<Option<String>>,
    /// iPhones absents du profil de WDA, en cours chez Apple : clé → où on en est
    attente_apple: Mutex<HashMap<String, Value>>,
    /// Arrivée de chaque nouvel iPhone, étape par étape et horodatée ; gardée dans arrivees.json pour
    /// survivre aux redémarrages de la ferme. clé → {nom, udid, etapes: [{titre, heure}], fini}
    historique: Mutex<HashMap<String, Value>>,
    fichier_historique: PathBuf,
    /// Une signature de WDA à la fois
    verrou_signature: tokio::sync::Mutex<()>,
    /// Autorisation du tunnel : un seul iPhone ouvert à la fois (Apple Pay)
    verrou_tunnel: tokio::sync::Mutex<()>,
    code_distance: tokio::sync::Mutex<Option<Instant>>,
    /// Inscrire chez Apple (puis signer WDA pour eux) les nouveaux iPhones tout seuls (« signer_auto », oui par
    /// défaut). Sinon seulement ceux demandés depuis l'app (a_signer).
    signer_auto: std::sync::atomic::AtomicBool,
    /// Activer le mode développeur des nouveaux iPhones à distance (« mode_dev_auto », oui par défaut). iOS ne le
    /// permet que sans code : sinon, ou coupé, l'option est montrée dans Réglages et la personne l'active.
    mode_dev_auto: std::sync::atomic::AtomicBool,
    /// Remplacer WDA sur les iPhones quand celui de la ferme change (« wda_maj_auto », oui par défaut). Lu par les
    /// sessions dans la config (SCX_FERME_CONFIG) à chaque lancement de WDA ; coupé : clic droit › « Mettre à jour WDA ».
    wda_maj_auto: std::sync::atomic::AtomicBool,
    /// Lien iCloud du raccourci « ios-scrcpy » de l'utilisateur (« raccourci_icloud »), que les sessions installent
    raccourci_icloud: Mutex<Option<String>>,
    /// Wi-Fi de base des iPhones (« wifi » : nom, mot de passe) : ce que l'API en montre, jamais le mot de passe
    wifi: Mutex<Value>,
    /// Oublier un iPhone resté débranché plus de OUBLI_DEBRANCHE (« oublier_debranches », non par défaut). Le délai
    /// laisse passer un redémarrage (iOS coupe l'USB jusqu'au premier déverrouillage).
    oublier_debranches: std::sync::atomic::AtomicBool,
    /// clé → début de la demande (secondes UNIX) ; gardé dans ferme.json (« a_signer ») : une relance de la ferme
    /// (mise à jour) ne fait plus oublier une signature demandée.
    a_signer: Mutex<HashMap<String, u64>>,
    /// iPhones couverts par le profil de WDA, relu quand wda.ipa change : (date du fichier, clés)
    cache_couverts: Mutex<Option<(Option<std::time::SystemTime>, Option<HashSet<String>>)>>,
    /// Le profil de WDA lu avec la couverture : fin de validité, équipe, nombre d'iPhones (null : aucun)
    profil_wda: Mutex<Value>,
    adopter_nouveaux: bool,
    verrou_config: tokio::sync::Mutex<()>,
    /// Setup des iPhones (réglages, iOS, apps, écran d'accueil)
    setup: setup::Setup,
    arret: AtomicBool,
    arret_signal: Notify,
}

pub struct Telephone {
    /// Nom affiché ; modifiable (/api/renommer), donc lu par nom()
    nom: Mutex<String>,
    /// Mode vidéo choisi pour ce téléphone (wda, quicktime, coredevice, captures), sinon celui de la ferme.
    video: Mutex<Option<String>>,
    /// Prochain démarrage demandé par la personne : passe devant les relances automatiques.
    prioritaire: std::sync::atomic::AtomicBool,
    /// Démarrage en cours d'une relance après panne, à abandonner pour un démarrage prioritaire.
    ceder: std::sync::atomic::AtomicBool,
    en_relance: std::sync::atomic::AtomicBool,
    pub udid: String,
    pub cle: String,
    /// port de ferme.json (ou par défaut) ; la session écoute sur `port()`, un autre s'il était pris
    pub port_voulu: u16,
    port_actuel: std::sync::atomic::AtomicU16,
    options: Vec<String>,
    config: Value,
    pub jeton: String,
    journal: PathBuf,
    etat: Mutex<Etat>,
    reveil: Notify,
    ecran: tokio::sync::Mutex<()>,
    /// Relevé USB (mesures.rs) : modèle, iOS, batterie, température, santé
    mesures: Mutex<Value>,
    dernier_test: Mutex<Value>,
    /// Son service d'affichage n'offre pas de flux CoreDevice (vu sur un iPhone 12 mini en iOS 26.6) : comme avant
    /// iOS 27, WDA s'il est signé, sinon des captures. Remis à zéro au redémarrage de la ferme.
    sans_flux_coredevice: std::sync::atomic::AtomicBool,
    /// Mode vidéo avec lequel la session en cours a été lancée (l'app affiche celui-là, pas un mode recalculé)
    video_lancee: Mutex<Option<String>>,
    /// Vu sur l'USB depuis le démarrage de la ferme : sinon, absent, il est « débranché » tout de suite
    /// (pas « recherche » à chaque ouverture de l'app pour un iPhone rangé)
    vu_usb: std::sync::atomic::AtomicBool,
    /// Son adresse sur le Wi-Fi, quand il n'a pas de câble (sans_fil.rs)
    wifi: Mutex<Option<std::net::IpAddr>>,
    /// Session demandée sans câble
    par_wifi: std::sync::atomic::AtomicBool,
    /// Proxy 4G ouvert (proxy4g.rs)
    proxy: Mutex<Option<Arc<proxy4g::Proxy>>>,
    /// Tunnel : tout le trafic par un proxy (vpn.rs)
    vpn: Mutex<vpn::Suivi>,
}

struct Etat {
    voulu: bool,
    etat: &'static str,
    message: String,
    depuis: Instant,
    pid: Option<u32>,
    relances: u32,
    echecs: usize,
    rapides: VecDeque<Instant>,
    niveau_clignote: u32,
    attendre_jusqua: Option<Instant>,
    absent_depuis: Option<Instant>,
    /// Fermé puis vu absent de l'USB : rebranché, il repart tout seul.
    parti_ferme: bool,
    deverrouille: bool,
    dernier_usage: Instant,
    garder_jusqua: Option<Instant>,
    /// Utilisé depuis le dernier verrouillage réussi (ou jamais verrouillé) : à verrouiller au repos
    a_verrouiller: bool,
    /// Ouvertures ratées de suite : « garder déverrouillé » s'arrête à ESSAIS_OUVERTURE
    ouvertures_ratees: u32,
    verrouille_a: Option<Instant>,
    verrous_rates: u32,
    lance_a: Instant,
    /// Revenu sur l'USB après une vraie absence : quelqu'un vient de le brancher
    branche_a: Option<Instant>,
    panne: String,
    /// Quelqu'un regarde l'écran (page de la session ouverte)
    regardee: bool,
    /// Démarrage : étape en cours sur 4 (0 hors démarrage)
    etape: u8,
}

impl Etat {
    /// Vu sur l'USB. Rebranché après une absence : les échecs d'avant ne le font plus attendre.
    fn revenu_usb(&mut self) {
        if self.absent_depuis.take().is_some_and(|t| t.elapsed() >= GRACE_USB) {
            self.echecs = 0;
            self.niveau_clignote = 0;
            self.rapides.clear();
            self.attendre_jusqua = None;
            self.branche_a = Some(Instant::now());
        }
    }

    /// Compte un échec à l'heure `maintenant` et fixe l'attente avant la prochaine tentative (rendue en s).
    fn compter_echec(&mut self, cause: &str, maintenant: Instant) -> u64 {
        self.relances += 1;
        self.echecs += 1;
        self.panne = cause.to_owned();
        if maintenant.saturating_duration_since(self.lance_a) < Duration::from_secs(60) {
            self.rapides.push_back(maintenant);
        }
        while self.rapides.front().is_some_and(|r| maintenant - *r > Duration::from_secs(600)) {
            self.rapides.pop_front();
        }
        let mut attente = ATTENTES[self.echecs.min(ATTENTES.len()) - 1];
        if self.rapides.len() >= 6 {
            // clignote : 6 sorties rapides en 10 min
            self.niveau_clignote += 1;
            self.rapides.clear();
            attente = attente.max(60.min(10u64.saturating_mul(2u64.saturating_pow(self.niveau_clignote - 1))));
        }
        self.attendre_jusqua = Some(maintenant + Duration::from_secs(attente));
        attente
    }
}

/// Charge de la machine : moyenne sur 1 min rapportée au nombre de cœurs.
fn charge_machine() -> Value {
    let coeurs = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let Some(moyenne) = processus::charge_moyenne(coeurs) else { return json!({"coeurs": coeurs}) };
    let charge = ((moyenne / coeurs as f64) * 100.0).round().min(999.0);
    // Linux : occupation réelle du processeur entre deux lectures de /proc/stat (l'app lit toutes les 3 s),
    // et la mémoire vive d'après /proc/meminfo. Ailleurs : la charge moyenne sur 1 min.
    let cpu = cpu_instantane().or_else(|| cpu_mac(coeurs)).unwrap_or(charge);
    let mut r = json!({"charge": moyenne, "coeurs": coeurs, "pourcent": cpu});
    if let Some((total, dispo)) = processus::memoire_windows().or_else(memoire) {
        r["ram_total_go"] = json!((total as f64 / 1048576.0 * 10.0).round() / 10.0);
        r["ram_utilisee_go"] = json!(((total - dispo) as f64 / 1048576.0 * 10.0).round() / 10.0);
        r["ram_pourcent"] = json!(((total - dispo) as f64 / total as f64 * 100.0).round());
    }
    r
}

/// % du processeur occupé depuis la lecture précédente de /proc/stat (None hors Linux ou au premier appel).
fn cpu_instantane() -> Option<f64> {
    static AVANT: Mutex<Option<(u64, u64)>> = Mutex::new(None);
    let texte = std::fs::read_to_string("/proc/stat").ok()?;
    let v: Vec<u64> = texte.lines().next()?.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 5 {
        return None;
    }
    let total: u64 = v.iter().take(8).sum();
    let repos = v[3] + v[4];
    // Deux lectures trop rapprochées (deux clients à la même milliseconde) donnaient 100 % : la mesure
    // couvre au moins ~1 s de temps processeur (cœurs × 100 tops), sinon la valeur d'avant est rendue.
    static DERNIER: Mutex<Option<f64>> = Mutex::new(None);
    let coeurs = texte.lines().filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(|b| b.is_ascii_digit())).count().max(1) as u64;
    let mut avant = AVANT.lock().unwrap();
    let Some((t0, r0)) = *avant else {
        *avant = Some((total, repos));
        return None;
    };
    let dt = total.saturating_sub(t0);
    if dt < coeurs * 100 {
        return *DERNIER.lock().unwrap();
    }
    let r = ((1.0 - repos.saturating_sub(r0) as f64 / dt as f64) * 100.0).clamp(0.0, 100.0).round();
    *avant = Some((total, repos));
    *DERNIER.lock().unwrap() = Some(r);
    Some(r)
}

/// Mémoire vive en Kio : (totale, disponible), d'après /proc/meminfo.
/// macOS : processeur (somme des %CPU des processus / cœurs) et mémoire (utilisée comme dans le Moniteur
/// d'activité : active + câblée + compressée), lus par ps, sysctl et vm_stat.
#[cfg(target_os = "macos")]
fn cpu_mac(coeurs: usize) -> Option<f64> {
    let o = std::process::Command::new("ps").args(["-A", "-o", "%cpu="]).output().ok()?;
    let somme: f64 = String::from_utf8_lossy(&o.stdout).lines().filter_map(|l| l.trim().replace(',', ".").parse::<f64>().ok()).sum();
    Some((somme / coeurs as f64).clamp(0.0, 100.0).round())
}
#[cfg(not(target_os = "macos"))]
fn cpu_mac(_: usize) -> Option<f64> {
    None
}

/// (total, disponible) en kio
fn memoire() -> Option<(u64, u64)> {
    #[cfg(target_os = "macos")]
    {
        let total: u64 = String::from_utf8_lossy(&std::process::Command::new("sysctl").args(["-n", "hw.memsize"]).output().ok()?.stdout).trim().parse().ok()?;
        let vm = String::from_utf8_lossy(&std::process::Command::new("vm_stat").output().ok()?.stdout).into_owned();
        let page: u64 = vm.split("page size of ").nth(1).and_then(|x| x.split_whitespace().next()).and_then(|x| x.parse().ok()).unwrap_or(16384);
        let pages = |cle: &str| vm.lines().find(|l| l.starts_with(cle)).and_then(|l| l.split(':').nth(1)).and_then(|x| x.trim().trim_end_matches('.').parse::<u64>().ok()).unwrap_or(0);
        let utilisee = (pages("Pages active") + pages("Pages wired down") + pages("Pages occupied by compressor")) * page;
        return Some((total / 1024, total.saturating_sub(utilisee) / 1024));
    }
    #[allow(unreachable_code)]
    let texte = std::fs::read_to_string("/proc/meminfo").ok()?;
    let lire = |cle: &str| texte.lines().find(|l| l.starts_with(cle))?.split_whitespace().nth(1)?.parse::<u64>().ok();
    let total = lire("MemTotal:")?;
    Some((total, lire("MemAvailable:")?.min(total)))
}

/// Réglages du flux modifiables depuis l'app : clé JSON → option d'ios-scrcpy
const REGLAGES_VIDEO: &[(&str, &str)] = &[
    ("ips", "--ips"), ("echelle", "--echelle"), ("debit", "--debit"), ("qualite", "--qualite"),
    ("ips_cache", "--ips-cache"), ("echelle_cache", "--echelle-cache"), ("debit_cache", "--debit-cache"),
];
const MODES_VIDEO: [&str; 4] = ["wda", "quicktime", "coredevice", "captures"];

/// Modes vidéo que la session Rust (`scx session`) sait faire. Sans « moteur » dans ferme.json, un iPhone dans
/// un de ces modes passe par la session Rust ; les autres modes passent par ios_scrcpy.py (V1, Python).
/// Un mode porté en Rust dans scx-session : l'ajouter ici, rien d'autre à changer (ferme, API, app).
pub const MODES_RUST: &[&str] = &["wda", "coredevice", "captures"];

/// Moteur d'une session : la session Rust (`scx session`) ou ios_scrcpy.py (Python).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Moteur {
    Rust,
    Python,
}

impl Moteur {
    pub fn nom(self) -> &'static str {
        match self {
            Moteur::Rust => "rust",
            Moteur::Python => "python",
        }
    }
}

/// Le moteur d'une session : « moteur » du téléphone, sinon celui de la ferme. « python » est toujours suivi ;
/// « rust » ou rien : la session Rust si elle sait faire le mode vidéo (MODES_RUST), sinon Python. Une valeur
/// inconnue compte comme rien.
pub fn moteur_pour(tel: Option<&str>, ferme: Option<&str>, video: &str) -> Moteur {
    let valide = |m: &&str| matches!(*m, "python" | "rust");
    match tel.filter(valide).or(ferme.filter(valide)) {
        Some("python") => Moteur::Python,
        _ if MODES_RUST.contains(&video) => Moteur::Rust,
        _ => Moteur::Python,
    }
}

/// Le mode vidéo d'une ligne de ferme.json, sinon celui de la ferme (« video », puis le « --video » des
/// options), wda sinon. Même règle que Chef::video_defaut, lue directement dans le fichier.
fn video_de_ligne(config: &Value, ligne: &Value) -> String {
    let valable = |v: Option<&Value>| v.and_then(|v| v.as_str()).filter(|v| MODES_VIDEO.contains(v)).map(str::to_owned);
    valable(ligne.get("video")).or_else(|| valable(config.get("video"))).unwrap_or_else(|| {
        let o = liste(config, "options").unwrap_or_default();
        o.iter().position(|x| x == "--video").and_then(|i| o.get(i + 1)).cloned().unwrap_or_else(|| "wda".into())
    })
}

/// Les téléphones de ferme.json (par nom) qui ont besoin de la session Python.
pub fn besoins_python(config: &Value) -> Vec<String> {
    let ferme = config.get("moteur").and_then(|m| m.as_str());
    config
        .get("telephones")
        .and_then(|t| t.as_array())
        .map(|lignes| {
            lignes
                .iter()
                .filter(|l| moteur_pour(l.get("moteur").and_then(|m| m.as_str()), ferme, &video_de_ligne(config, l)) == Moteur::Python)
                .map(|l| texte(l, "nom").or_else(|| texte(l, "udid")).unwrap_or_default())
                .collect()
        })
        .unwrap_or_default()
}

pub fn cle_de(udid: &str) -> String {
    udid.replace('-', "").to_uppercase()
}

fn maintenant_texte() -> String {
    chrono::Local::now().format("%F %T").to_string()
}

pub fn jeton_aleatoire() -> String {
    let mut octets = [0u8; 9];
    getrandom::fill(&mut octets).expect("aléa du système");
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut sortie = String::new();
    for bloc in octets.chunks(3) {
        let n = (bloc[0] as u32) << 16 | (bloc[1] as u32) << 8 | bloc[2] as u32;
        for decalage in [18, 12, 6, 0] {
            sortie.push(ALPHABET[(n >> decalage & 63) as usize] as char);
        }
    }
    // jamais de « - » en tête : passé en argument, il serait pris pour une option
    if sortie.starts_with(['-', '_']) {
        sortie.replace_range(..1, "j");
    }
    sortie
}

pub fn chemin_maison(texte: &str) -> PathBuf {
    match texte.strip_prefix("~/") {
        Some(reste) => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(reste),
        None => PathBuf::from(texte),
    }
}

fn texte(v: &Value, cle: &str) -> Option<String> {
    v.get(cle).and_then(|x| x.as_str()).map(str::to_owned)
}

fn liste(v: &Value, cle: &str) -> Option<Vec<String>> {
    v.get(cle).and_then(|x| x.as_array()).map(|a| {
        a.iter().map(|o| o.as_str().map(str::to_owned).unwrap_or_else(|| o.to_string())).collect()
    })
}

impl Chef {
    pub fn nouveau(reglages: Reglages) -> Result<Arc<Chef>> {
        let config: Value = serde_json::from_slice(
            &std::fs::read(&reglages.config).with_context(|| format!("{} illisible", reglages.config.display()))?,
        )
        .context("ferme.json : JSON invalide")?;
        let base = reglages.config.parent().map(Path::to_path_buf).unwrap_or_default();
        let dossier_journaux = texte(&config, "journaux").map(|j| chemin_maison(&j)).unwrap_or(base.join("journaux"));
        std::fs::create_dir_all(&dossier_journaux)?;
        // Les journaux des sessions contiennent leurs jetons.
        #[cfg(unix)]
        std::fs::set_permissions(&dossier_journaux, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let fichier_jetons = dossier_journaux.join("jetons.json");
        let jetons: HashMap<String, String> = std::fs::read(&fichier_jetons)
            .ok()
            .and_then(|o| serde_json::from_slice(&o).ok())
            .unwrap_or_default();
        let fichier_historique = dossier_journaux.join("arrivees.json");
        let historique: HashMap<String, Value> =
            std::fs::read(&fichier_historique).ok().and_then(|o| serde_json::from_slice(&o).ok()).unwrap_or_default();
        // sans « fichier_code » : l'emplacement habituel (le code s'enregistre depuis l'app, Paramètres › Codes)
        let fichier_code = Some(chemin_maison(&texte(&config, "fichier_code").unwrap_or_else(|| "~/.config/ios-remote/code".into())));
        let ecoute_sessions = texte(&config, "ecoute").unwrap_or("127.0.0.1".into());
        let local = matches!(ecoute_sessions.as_str(), "127.0.0.1" | "localhost");
        let hote_public = texte(&config, "hote").unwrap_or_else(|| {
            if local { "127.0.0.1".into() } else { std::fs::read_to_string("/etc/hostname").unwrap_or_default().trim().into() }
        });
        // négatif : 0 (Duration::from_secs_f64 refuse les valeurs négatives)
        let nombre = |cle: &str, defaut: f64| config.get(cle).and_then(|v| v.as_f64()).unwrap_or(defaut).max(0.0);
        // « https » : true (écart de 1000) ou un nombre ; chaque port est servi en https par Tailscale à port + écart
        let https = match config.get("https") {
            Some(Value::Bool(true)) => Some(1000),
            Some(v) => v.as_u64().map(|n| n as u16).filter(|n| *n > 0),
            None => None,
        };
        let site = texte(&config, "site").map(|s| s.replace("{hote}", &hote_public)).or_else(|| {
            // API ouverte au réseau : son adresse directe ; locale : pas de lien (rien à ouvrir d'ailleurs)
            match https {
                Some(ecart) => Some(format!("https://{hote_public}:{}/app/", reglages.port_api + ecart)),
                None => (!matches!(reglages.ecoute_api.as_str(), "127.0.0.1" | "localhost"))
                    .then(|| format!("http://{hote_public}:{}/app/", reglages.port_api)),
            }
        });
        let ensemble = match nombre("demarrages_ensemble", 0.0) as usize {
            0 => tokio::sync::Semaphore::MAX_PERMITS, // tous à la fois
            n => n,
        };
        let chef = Arc::new(Chef {
            journal_ferme: dossier_journaux.join("ferme.log"),
            fichier_jetons,
            jetons: Mutex::new(jetons),
            options: Mutex::new(liste(&config, "options").unwrap_or_default()),
            moteur: texte(&config, "moteur"),
            programme_rust: texte(&config, "scx")
                .map(|p| chemin_maison(&p))
                .or_else(|| std::env::current_exe().ok())
                .unwrap_or_else(|| "scx".into()),
            tunnels: tokio::sync::Mutex::new(HashMap::new()),
            etat_tunnels: Mutex::new(HashMap::new()),
            tunnel_auto: config.get("tunnel_go_ios").and_then(|v| v.as_bool()).unwrap_or(true),
            go_ios: texte(&config, "go_ios").map(|p| chemin_maison(&p)),
            deverrouiller: config.get("deverrouiller").and_then(|v| v.as_bool()).unwrap_or(fichier_code.is_some()),
            fichier_code,
            site,
            hote_public,
            ecoute_sessions,
            modele_url: texte(&config, "url").unwrap_or(if https.is_some() {
                "https://{hote}:{port_https}/?jeton={jeton}".into()
            } else {
                "http://{hote}:{port}/?jeton={jeton}".into()
            }),
            https,
            verrouiller_au_repos: config.get("verrouiller_au_repos").and_then(|v| v.as_bool()).unwrap_or(true),
            repos: Mutex::new(Duration::from_secs_f64(nombre("repos", 60.0))),
            relance_decharge: Mutex::new((
                config.pointer("/relance_decharge/active").and_then(|v| v.as_bool()).unwrap_or(false),
                config.pointer("/relance_decharge/seuil").and_then(|v| v.as_f64()).filter(|v| (1.0..=95.0).contains(v)).unwrap_or(30.0),
            )),
            ecart: Duration::from_secs_f64(nombre("ecart", 2.0)),
            prioritaires: Default::default(),
            ensemble,
            places: tokio::sync::Semaphore::new(ensemble),
            liberee: Mutex::new(None),
            choix_port: Mutex::new(()),
            en_file: Mutex::new(Vec::new()),
            evenements: Mutex::new(VecDeque::new()),
            branches: Mutex::new(None),
            ids_usb: Mutex::new(HashMap::new()),
            telephones: Mutex::new(Vec::new()),
            ignorer: Mutex::new(liste(&config, "ignorer").unwrap_or_default().iter().map(|u| cle_de(u)).collect()),
            // plus d'accord demandé : un iPhone branché entre dans la ferme, Mac personnel compris (« demander »
            // vaut désormais « oui » ; « ignorer » garde ceux à laisser de côté)
            demander_accord: false,
            acceptes: Mutex::new(HashSet::new()),
            adoptions: Mutex::new(HashMap::new()),
            video_ferme: Mutex::new(config.get("video").and_then(|v| v.as_str()).filter(|v| MODES_VIDEO.contains(v)).map(str::to_owned)),
            attente_apple: Mutex::new(HashMap::new()),
            historique: Mutex::new(historique),
            fichier_historique,
            verrou_signature: tokio::sync::Mutex::new(()),
            verrou_tunnel: tokio::sync::Mutex::new(()),
            code_distance: tokio::sync::Mutex::new(None),
            signer_auto: std::sync::atomic::AtomicBool::new(config.get("signer_auto").and_then(|v| v.as_bool()).unwrap_or(true)),
            mode_dev_auto: std::sync::atomic::AtomicBool::new(config.get("mode_dev_auto").and_then(|v| v.as_bool()).unwrap_or(true)),
            wda_maj_auto: std::sync::atomic::AtomicBool::new(config.get("wda_maj_auto").and_then(|v| v.as_bool()).unwrap_or(true)),
            raccourci_icloud: Mutex::new(config.get("raccourci_icloud").and_then(|v| v.as_str()).map(str::to_owned)),
            wifi: Mutex::new(wifi_public(config.get("wifi"))),
            oublier_debranches: std::sync::atomic::AtomicBool::new(config.get("oublier_debranches").and_then(|v| v.as_bool()).unwrap_or(false)),
            a_signer: Mutex::new(
                config.get("a_signer").and_then(|v| v.as_object())
                    .map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_u64().unwrap_or(0))).collect())
                    .unwrap_or_default(),
            ),
            cache_couverts: Mutex::new(None),
            profil_wda: Mutex::new(Value::Null),
            adopter_nouveaux: config.get("adopter_nouveaux").and_then(|v| v.as_bool()).unwrap_or(false)
                || config.get("adopter_nouveaux").and_then(|v| v.as_str()) == Some("demander"),
            verrou_config: tokio::sync::Mutex::new(()),
            setup: setup::Setup::nouveau(&base),
            arret: AtomicBool::new(false),
            arret_signal: Notify::new(),
            dossier_journaux,
            reglages,
        });
        let lignes = config.get("telephones").and_then(|t| t.as_array()).cloned().unwrap_or_default();
        for (i, ligne) in lignes.iter().enumerate() {
            let tel = chef.creer_telephone(ligne, i);
            chef.telephones.lock().unwrap().push(tel);
        }
        chef.enregistrer_jetons();
        let ouvrir = config.get("ouvrir_au_demarrage").and_then(|v| v.as_bool()).unwrap_or(false);
        if ouvrir {
            for t in chef.telephones.lock().unwrap().iter() {
                // « desactive » : jamais ouvert tout seul (code inconnu…)
                if !t.config.get("desactive").and_then(|v| v.as_bool()).unwrap_or(false) {
                    t.ouvrir();
                }
            }
        }
        Ok(chef)
    }

    fn creer_telephone(&self, ligne: &Value, index: usize) -> Arc<Telephone> {
        let udid = texte(ligne, "udid").unwrap_or_default();
        let nom = texte(ligne, "nom").unwrap_or(udid.clone());
        let port = ligne.get("port").and_then(|p| p.as_u64()).unwrap_or(8750 + 10 * index as u64) as u16;
        let jeton = texte(ligne, "jeton").unwrap_or_else(|| self.jeton_de(&udid));
        let propre: String = nom.chars().map(|c| if c.is_ascii_alphanumeric() || "_.-".contains(c) { c } else { '_' }).collect();
        let maintenant = Instant::now();
        Arc::new(Telephone {
            cle: cle_de(&udid),
            prioritaire: Default::default(),
            ceder: Default::default(),
            en_relance: Default::default(),
            video: Mutex::new(texte(ligne, "video").filter(|v| MODES_VIDEO.contains(&v.as_str()))),
            options: liste(ligne, "options").unwrap_or_default(),
            config: ligne.clone(),
            journal: self.dossier_journaux.join(format!("{propre}.log")),
            etat: Mutex::new(Etat {
                voulu: false,
                etat: "fermé",
                message: String::new(),
                depuis: maintenant,
                pid: None,
                relances: 0,
                echecs: 0,
                rapides: VecDeque::new(),
                niveau_clignote: 0,
                attendre_jusqua: None,
                absent_depuis: None,
                parti_ferme: false,
                deverrouille: false,
                dernier_usage: maintenant,
                garder_jusqua: None,
                a_verrouiller: true,
                ouvertures_ratees: 0,
                verrouille_a: None,
                verrous_rates: 0,
                lance_a: maintenant,
                branche_a: None,
                panne: String::new(),
                regardee: false,
                etape: 0,
            }),
            reveil: Notify::new(),
            ecran: tokio::sync::Mutex::new(()),
            mesures: Mutex::new(json!({})),
            dernier_test: Mutex::new(Value::Null),
            sans_flux_coredevice: std::sync::atomic::AtomicBool::new(false),
            video_lancee: Mutex::new(None),
            vu_usb: std::sync::atomic::AtomicBool::new(false),
            wifi: Mutex::new(None),
            par_wifi: std::sync::atomic::AtomicBool::new(false),
            proxy: Mutex::new(None),
            vpn: Mutex::default(),
            nom: Mutex::new(nom),
            udid,
            port_voulu: port,
            port_actuel: port.into(),
            jeton,
        })
    }

    fn jeton_de(&self, udid: &str) -> String {
        self.jetons.lock().unwrap().entry(udid.to_owned()).or_insert_with(jeton_aleatoire).clone()
    }

    fn enregistrer_jetons(&self) {
        let donnees = serde_json::to_vec(&*self.jetons.lock().unwrap()).unwrap_or_default();
        let _ = std::fs::write(&self.fichier_jetons, donnees);
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&self.fichier_jetons, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    }

    /// Le code des iPhones : relu à chaque lancement, jamais écrit ailleurs ni journalisé.
    fn code(&self, fichier: Option<&str>) -> String {
        let fichier = fichier.map(chemin_maison).or_else(|| self.fichier_code.clone());
        fichier
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|c| c.trim().to_owned())
            .unwrap_or_else(|| std::env::var("IPHONE_CODE").unwrap_or_default())
    }

    async fn code_distance(&self, t: &Telephone, adresse: &str) -> Result<&'static str> {
        let adresse = scx_session::distance::adresse_locale(adresse)?;
        // un à la fois, et jamais deux essais coup sur coup
        let mut dernier = self.code_distance.try_lock().map_err(|_| anyhow!("un code est déjà en train d'être tapé"))?;
        if dernier.is_some_and(|d| d.elapsed() < Duration::from_secs(10)) {
            bail!("un code vient d'être tapé : réessaie dans 10 s");
        }
        let code = self.code(t.config.get("fichier_code").and_then(|f| f.as_str()));
        let r = scx_session::distance::taper_code(adresse, &code).await;
        *dernier = Some(Instant::now());
        self.noter(&t.nom(), &r.as_ref().map_or_else(|e| format!("code à distance : {e:#}"), |m| format!("code à distance : {m}")), "");
        r
    }

    fn arrete(&self) -> bool {
        self.arret.load(Ordering::Relaxed)
    }

    /// Le câble, vraiment (une session par le Wi-Fi compte aussi comme branchée ailleurs).
    fn sur_usb(&self, cle: &str) -> bool {
        self.ids_usb.lock().unwrap().get(cle).is_some_and(|i| *i != scx_device::sans_fil::SANS_CABLE) && self.branche(cle) == Some(true)
    }

    /// Some(vrai/faux), ou None si usbmuxd ne répond pas.
    fn branche(&self, cle: &str) -> Option<bool> {
        self.branches.lock().unwrap().as_ref().map(|b| b.contains(cle))
    }

    pub fn noter(&self, qui: &str, cause: &str, suite: &str) {
        let ligne = json!({"heure": maintenant_texte(), "tel": qui, "cause": cause, "suite": suite});
        {
            let mut ev = self.evenements.lock().unwrap();
            ev.push_back(ligne.clone());
            while ev.len() > 300 {
                ev.pop_front();
            }
        }
        let heure = chrono::Local::now().format("%T");
        if suite.is_empty() {
            println!("[{heure}] {qui} : {cause}");
        } else {
            println!("[{heure}] {qui} : {cause} ({suite})");
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&self.journal_ferme) {
            let _ = writeln!(f, "{ligne}");
        }
    }

    /// Une étape de l'arrivée d'un iPhone, horodatée et gardée sur le disque.
    pub(crate) fn histoire(&self, cle: &str, udid: &str, nom: &str, titre: &str) {
        let mut h = self.historique.lock().unwrap();
        let a = h.entry(cle.to_owned()).or_insert_with(|| json!({"udid": udid, "etapes": [], "fini": null}));
        if !nom.is_empty() {
            a["nom"] = json!(nom);
        }
        if let Some(e) = a["etapes"].as_array_mut() {
            e.push(json!({"titre": titre, "heure": maintenant_texte()}));
        }
        self.enregistrer_historique(&h);
    }

    /// Les arrivées finies depuis plus de 7 jours sont oubliées.
    fn enregistrer_historique(&self, h: &HashMap<String, Value>) {
        let limite = chrono::Utc::now().timestamp() - 7 * 86400;
        let garde: HashMap<&String, &Value> = h
            .iter()
            .filter(|(_, a)| a["fini_unix"].as_i64().is_none_or(|f| f > limite))
            .collect();
        let provisoire = self.fichier_historique.with_extension("json.nouveau");
        if std::fs::write(&provisoire, serde_json::to_vec(&garde).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&provisoire, &self.fichier_historique);
        }
    }

    pub(crate) fn histoire_contient(&self, cle: &str, titre: &str) -> bool {
        self.historique.lock().unwrap().get(cle).and_then(|a| a["etapes"].as_array()).is_some_and(|e| e.iter().any(|x| x["titre"] == titre))
    }

    pub(crate) fn historique_oublier(&self, cle: &str) {
        let mut h = self.historique.lock().unwrap();
        if h.remove(cle).is_some() {
            self.enregistrer_historique(&h);
        }
    }

    /// Premier « prêt » d'un iPhone arrivé : son arrivée est finie.
    fn finir_arrivee(&self, t: &Telephone) {
        let mut h = self.historique.lock().unwrap();
        let Some(a) = h.get_mut(&t.cle) else { return };
        if !a["fini"].is_null() {
            return;
        }
        if let Some(e) = a["etapes"].as_array_mut() {
            e.push(json!({"titre": "prêt", "heure": maintenant_texte()}));
        }
        a["fini"] = json!(maintenant_texte());
        a["fini_unix"] = json!(chrono::Utc::now().timestamp());
        self.enregistrer_historique(&h);
    }

    /// « Ignorer » depuis l'app : ajouté à « ignorer » de ferme.json, plus jamais proposé ni touché.
    async fn ignorer_pour_toujours(&self, udid: &str) -> Result<()> {
        let cle = cle_de(udid);
        let _verrou = self.verrou_config.lock().await;
        let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
        let liste = config
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("ferme.json n'est pas un objet"))?
            .entry("ignorer")
            .or_insert(json!([]))
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("« ignorer » n'est pas une liste"))?;
        if !liste.iter().any(|u| u.as_str().map(cle_de) == Some(cle.clone())) {
            liste.push(json!(udid));
        }
        let provisoire = self.reglages.config.with_extension("json.nouveau");
        std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
        std::fs::rename(&provisoire, &self.reglages.config)?;
        self.ignorer.lock().unwrap().insert(cle.clone());
        self.adoptions.lock().unwrap().remove(&cle);
        self.historique_oublier(&cle);
        self.noter(udid, "ignoré depuis l'app (ajouté à « ignorer »)", "");
        Ok(())
    }

    /// « oublier_debranches » : toutes les 30 s, retire ceux absents de l'USB depuis plus de OUBLI_DEBRANCHE.
    async fn oublier_les_debranches(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            if !self.oublier_debranches.load(std::sync::atomic::Ordering::Relaxed) {
                continue;
            }
            let partis: Vec<_> = self
                .telephones
                .lock()
                .unwrap()
                .iter()
                .filter(|t| t.etat.lock().unwrap().absent_depuis.is_some_and(|a| a.elapsed() >= OUBLI_DEBRANCHE))
                .cloned()
                .collect();
            for t in partis {
                match self.retirer(&t).await {
                    Ok(()) => self.noter(&t.nom(), "retiré : débranché depuis plus de 10 min", ""),
                    Err(e) => self.noter(&t.nom(), &format!("pas retiré ({e:#})"), "nouvel essai dans 30 s"),
                }
            }
        }
    }

    /// Retire un iPhone de la ferme : session arrêtée poliment, ligne ôtée de ferme.json, plus suivi.
    /// Rien n'est fait sur l'iPhone. Rebranché plus tard, il revient comme un nouvel iPhone.
    async fn retirer(&self, t: &Arc<Telephone>) -> Result<()> {
        t.fermer();
        let fin = Instant::now() + ARRET_MAX + Duration::from_secs(6);
        while Instant::now() < fin && t.etat.lock().unwrap().pid.is_some() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if t.etat.lock().unwrap().pid.is_some() {
            anyhow::bail!("sa session ne s'arrête pas : réessaie dans un moment");
        }
        {
            let _verrou = self.verrou_config.lock().await;
            let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
            let ports: HashMap<String, u16> = self.telephones.lock().unwrap().iter().map(|x| (x.cle.clone(), x.port_voulu)).collect();
            let liste = config
                .get_mut("telephones")
                .and_then(|l| l.as_array_mut())
                .ok_or_else(|| anyhow::anyhow!("« telephones » absent de ferme.json"))?;
            let cle_ligne = |l: &Value| l.get("udid").and_then(|u| u.as_str()).map(cle_de);
            let avant = liste.len();
            liste.retain(|l| cle_ligne(l) != Some(t.cle.clone()));
            if liste.len() == avant {
                anyhow::bail!("absent de ferme.json");
            }
            // les ports par défaut suivent la place dans la liste : on fige ceux des autres
            for l in liste.iter_mut() {
                if l.get("port").is_none()
                    && let Some(port) = cle_ligne(l).and_then(|c| ports.get(&c).copied())
                {
                    l["port"] = json!(port);
                }
            }
            let provisoire = self.reglages.config.with_extension("json.nouveau");
            std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
            std::fs::rename(&provisoire, &self.reglages.config)?;
        }
        self.telephones.lock().unwrap().retain(|x| !Arc::ptr_eq(x, t));
        scx_device::sans_fil::oublier(&t.udid);
        *t.proxy.lock().unwrap() = None;
        self.acceptes.lock().unwrap().remove(&t.cle);
        self.adoptions.lock().unwrap().remove(&t.cle);
        self.attente_apple.lock().unwrap().remove(&t.cle);
        self.historique_oublier(&t.cle);
        self.enregistrer_jetons();
        t.reveil.notify_one(); // sa boucle voit qu'il n'est plus là et s'arrête
        self.noter(&t.nom(), "retiré de la ferme depuis l'app", "");
        Ok(())
    }

    /// Nouveau nom d'un iPhone : ferme.json, puis la ferme (sans redémarrer sa session).
    async fn renommer(&self, t: &Telephone, nom: &str) -> Result<()> {
        let nom = nom.trim();
        if nom.is_empty() || nom.chars().count() > 40 || nom.chars().any(|c| c.is_control()) {
            anyhow::bail!("nom vide, trop long (40 caractères au plus) ou invalide");
        }
        if self.telephones.lock().unwrap().iter().any(|x| x.cle != t.cle && x.nom() == nom) {
            anyhow::bail!("« {nom} » est déjà pris");
        }
        let _verrou = self.verrou_config.lock().await;
        let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
        let ligne = config
            .get_mut("telephones")
            .and_then(|l| l.as_array_mut())
            .and_then(|l| l.iter_mut().find(|l| l.get("udid").and_then(|u| u.as_str()).map(cle_de) == Some(t.cle.clone())))
            .ok_or_else(|| anyhow::anyhow!("absent de ferme.json"))?;
        ligne["nom"] = json!(nom);
        let provisoire = self.reglages.config.with_extension("json.nouveau");
        std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
        std::fs::rename(&provisoire, &self.reglages.config)?;
        let ancien = std::mem::replace(&mut *t.nom.lock().unwrap(), nom.to_owned());
        if let Some(a) = self.historique.lock().unwrap().get_mut(&t.cle) {
            a["nom"] = json!(nom);
        }
        self.noter(nom, &format!("renommé (avant : {ancien})"), "");
        Ok(())
    }

    /// Écrit les signatures demandées (a_signer) dans ferme.json.
    pub(crate) async fn garder_a_signer(&self) {
        let valeur = json!(self.a_signer.lock().unwrap().clone());
        let _verrou = self.verrou_config.lock().await;
        let ecrit = (|| -> Result<()> {
            let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
            config["a_signer"] = valeur;
            let provisoire = self.reglages.config.with_extension("json.nouveau");
            std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
            std::fs::rename(&provisoire, &self.reglages.config)?;
            Ok(())
        })();
        if let Err(e) = ecrit {
            eprintln!("signatures demandées non gardées : {e:#}");
        }
    }

    /// Le mode vidéo des options de la ferme (« --video X »), wda sinon.
    fn video_defaut(&self) -> String {
        if let Some(v) = self.video_ferme.lock().unwrap().clone() {
            return v;
        }
        let o = self.options.lock().unwrap();
        o.iter().position(|x| x == "--video").and_then(|i| o.get(i + 1)).cloned().unwrap_or_else(|| {
            // Rien de choisi : WDA s'il y a un WDA signé sur cette machine, sinon CoreDevice (aucun compte Apple
            // demandé : un nouvel iPhone s'affiche tout de suite ; WDA viendra une fois un compte connecté)
            if scx_signature::iphones_du_profil_ipa(&self.reglages.ipa_wda).is_ok() { "wda" } else { "coredevice" }.into()
        })
    }

    /// Les iPhones que la ferme a ouverts en s'arrêtant (reprise.json, à côté de ferme.json).
    fn fichier_reprise(&self) -> std::path::PathBuf {
        self.reglages.config.with_file_name("reprise.json")
    }

    /// Cet iPhone avait-il été ouvert par la ferme pour la reprise ? (une seule fois : retiré de la liste)
    fn reprise_prendre(&self, cle: &str) -> bool {
        let f = self.fichier_reprise();
        let Ok(mut l) = std::fs::read(&f).map_err(|_| ()).and_then(|b| serde_json::from_slice::<Vec<String>>(&b).map_err(|_| ())) else {
            return false;
        };
        let avant = l.len();
        l.retain(|c| c != cle);
        if l.len() == avant {
            return false;
        }
        let _ = if l.is_empty() { std::fs::remove_file(&f) } else { std::fs::write(&f, serde_json::to_vec(&l).unwrap_or_default()) };
        true
    }

    /// Le mode vidéo de cet iPhone dans ferme.json (vide : celui de la machine).
    async fn ecrire_video(&self, t: &Telephone, mode: &str) -> Result<()> {
        let _verrou = self.verrou_config.lock().await;
        let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
        let ligne = config
            .get_mut("telephones")
            .and_then(|l| l.as_array_mut())
            .and_then(|l| l.iter_mut().find(|l| l.get("udid").and_then(|u| u.as_str()).map(cle_de) == Some(t.cle.clone())))
            .and_then(|l| l.as_object_mut())
            .ok_or_else(|| anyhow::anyhow!("absent de ferme.json"))?;
        if mode.is_empty() { ligne.remove("video"); } else { ligne.insert("video".into(), json!(mode)); }
        let provisoire = self.reglages.config.with_extension("json.nouveau");
        std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
        std::fs::rename(&provisoire, &self.reglages.config)?;
        Ok(())
    }

    /// Change le mode vidéo d'un téléphone (vide : celui de la ferme), l'écrit dans ferme.json et relance sa
    /// session s'il tournait. Rend une fois la nouvelle session démarrée (ou 25 s au plus).
    async fn regler_video(&self, t: &Telephone, mode: &str) -> Result<bool> {
        let mode = mode.trim();
        if !mode.is_empty() && !MODES_VIDEO.contains(&mode) {
            anyhow::bail!("mode vidéo inconnu : {mode} (wda, quicktime, coredevice ou captures)");
        }
        // sans la session Python, l'iPhone passé en QuickTime ne redémarrerait plus : refusé avant de rien changer
        if mode == "quicktime"
            && let Some(manque) = python_manquant(&self.reglages)
        {
            anyhow::bail!("QuickTime passe par la session Python (V1), pas installée sur cette machine ({manque}) : garde wda ou coredevice");
        }
        self.ecrire_video(t, mode).await?;
        let moteur_avant = t.moteur(self);
        let avant = t.video_effective(self);
        let regle_avant = std::mem::replace(&mut *t.video.lock().unwrap(), (!mode.is_empty()).then(|| mode.to_owned()));
        let effectif = if mode.is_empty() { self.video_defaut() } else { mode.to_owned() };
        self.noter(&t.nom(), &format!("vidéo : {effectif}"), "");
        // Session Rust qui tourne et reste Rust : la vidéo bascule à chaud, sans couper la session (ni verrouiller
        // l'iPhone, ni perdre le doigt et WDA). Relance seulement si la session refuse ou ne répond pas.
        let en_cours = t.etat.lock().unwrap().pid.is_some();
        if t.voulu() && en_cours && avant != effectif && moteur_avant == Moteur::Rust && t.moteur(self) == Moteur::Rust {
            // noté avant la bascule : la surveillance ne doit pas relancer la session pendant qu'elle bascule
            let lancee_avant = t.video_lancee.lock().unwrap().replace(effectif.clone());
            match http::appel_session_code(t.port(), &t.jeton, "/video", &json!({"mode": effectif}), Duration::from_secs(90)).await {
                Ok((200, _)) => {
                    self.noter(&t.nom(), &format!("vidéo basculée à chaud : {avant} → {effectif}"), "");
                    return Ok(true);
                }
                // personne n'a posé le doigt : la session continue comme avant, la relancer ne ferait que redemander
                Ok((_, v)) if v["erreur"].as_str().is_some_and(|e| e.contains("Touch ID demandé")) => {
                    self.ecrire_video(t, regle_avant.as_deref().unwrap_or("")).await?;
                    *t.video.lock().unwrap() = regle_avant;
                    *t.video_lancee.lock().unwrap() = lancee_avant;
                    self.noter(&t.nom(), "pas de doigt posé pour WDA", &format!("reste en {avant}"));
                    anyhow::bail!("{}", v["erreur"].as_str().unwrap_or_default());
                }
                Ok((code, v)) => self.noter(&t.nom(), &format!("bascule à chaud refusée ({code} : {}) : relance de la session", v["erreur"].as_str().unwrap_or("?")), ""),
                Err(e) => self.noter(&t.nom(), &format!("bascule à chaud sans réponse ({e:#}) : relance de la session"), ""),
            }
            *t.video_lancee.lock().unwrap() = lancee_avant;
        }
        if t.voulu() && avant == effectif && en_cours {
            return Ok(true);
        }
        if t.voulu() {
            t.fermer();
            let fin = Instant::now() + Duration::from_secs(25);
            while Instant::now() < fin && t.etat.lock().unwrap().pid.is_some() {
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            t.prioritaire.store(true, std::sync::atomic::Ordering::SeqCst);
            t.ouvrir();
        }
        Ok(false)
    }

    /// Même mode vidéo pour tous les téléphones de la machine : ferme.json écrit une fois, sessions arrêtées
    /// ensemble puis relancées (prioritaires).
    async fn regler_video_tous(&self, mode: &str) -> Result<usize> {
        let mode = mode.trim();
        if !mode.is_empty() && !MODES_VIDEO.contains(&mode) {
            anyhow::bail!("mode vidéo inconnu : {mode} (wda, quicktime, coredevice ou captures)");
        }
        let tels: Vec<Arc<Telephone>> = self.telephones.lock().unwrap().clone();
        {
            let _verrou = self.verrou_config.lock().await;
            let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
            if let Some(lignes) = config.get_mut("telephones").and_then(|l| l.as_array_mut()) {
                for ligne in lignes.iter_mut().filter_map(|l| l.as_object_mut()) {
                    if mode.is_empty() { ligne.remove("video"); } else { ligne.insert("video".into(), json!(mode)); }
                }
            }
            let provisoire = self.reglages.config.with_extension("json.nouveau");
            std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
            std::fs::rename(&provisoire, &self.reglages.config)?;
        }
        let effectif = if mode.is_empty() { self.video_defaut() } else { mode.to_owned() };
        let mut a_relancer = Vec::new();
        // sessions Rust qui restent Rust : bascule à chaud, toutes ensemble ; les autres (ou un refus) sont relancées
        let mut a_chaud = tokio::task::JoinSet::new();
        let mut changes = 0;
        for t in &tels {
            let avant = t.video_effective(self);
            let moteur_avant = t.moteur(self);
            *t.video.lock().unwrap() = (!mode.is_empty()).then(|| mode.to_owned());
            if avant != effectif && t.voulu() {
                self.noter(&t.nom(), &format!("vidéo : {effectif} (toute la machine)"), "");
                changes += 1;
                if t.etat.lock().unwrap().pid.is_some() && moteur_avant == Moteur::Rust && t.moteur(self) == Moteur::Rust {
                    let lancee_avant = t.video_lancee.lock().unwrap().replace(effectif.clone());
                    let (t, effectif) = (t.clone(), effectif.clone());
                    a_chaud.spawn(async move {
                        let r = http::appel_session_code(t.port(), &t.jeton, "/video", &json!({"mode": effectif}), Duration::from_secs(90)).await;
                        (t, matches!(r, Ok((200, _))), lancee_avant)
                    });
                } else {
                    t.fermer();
                    a_relancer.push(t.clone());
                }
            }
        }
        for (t, ok, lancee_avant) in a_chaud.join_all().await {
            if !ok {
                *t.video_lancee.lock().unwrap() = lancee_avant;
                self.noter(&t.nom(), "bascule à chaud refusée : relance de la session", "");
                t.fermer();
                a_relancer.push(t);
            }
        }
        let fin = Instant::now() + Duration::from_secs(25);
        while Instant::now() < fin && a_relancer.iter().any(|t| t.etat.lock().unwrap().pid.is_some()) {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        for t in &a_relancer {
            t.prioritaire.store(true, std::sync::atomic::Ordering::SeqCst);
            t.ouvrir();
        }
        Ok(changes)
    }

    /// Réglages du flux vidéo pris dans les options de la ferme (« --ips-cache 1 »…), null si absents.
    fn reglages_video(&self) -> Value {
        let o = self.options.lock().unwrap();
        let val = |nom: &str| o.iter().position(|x| x == nom).and_then(|i| o.get(i + 1)).and_then(|v| v.parse::<f64>().ok());
        let mut r = json!({"h264": o.iter().any(|x| x == "--h264")});
        for (cle, opt) in REGLAGES_VIDEO {
            r[*cle] = json!(val(opt).or_else(|| if *opt == "--qualite" { val("-q") } else { None }));
        }
        r
    }

    /// Écrit les réglages du flux dans ferme.json (options de la ferme) ; « appliquer » relance les sessions
    /// ouvertes, une à la fois. Rend le nombre de sessions relancées.
    async fn regler_reglages_video(&self, reglages: &Value, appliquer: bool) -> Result<usize> {
        let mut options = self.options.lock().unwrap().clone();
        // retire les réglages connus (et leur valeur), puis remet ceux demandés
        let mut i = 0;
        while i < options.len() {
            let o = options[i].as_str();
            if o == "--h264" { options.remove(i); continue; }
            if o == "-q" || REGLAGES_VIDEO.iter().any(|(_, opt)| *opt == o) { options.remove(i); if i < options.len() { options.remove(i); } continue; }
            i += 1;
        }
        if reglages.get("h264").and_then(|v| v.as_bool()).unwrap_or(false) { options.push("--h264".into()); }
        for (cle, opt) in REGLAGES_VIDEO {
            if let Some(v) = reglages.get(*cle).and_then(|v| v.as_f64()) {
                anyhow::ensure!(v > 0.0 && v <= 1000.0, "valeur hors limites pour {cle}");
                let texte = if *cle == "debit" || *cle == "debit_cache" { format!("{v}") } else { format!("{}", v.round() as i64) };
                options.push((*opt).into());
                options.push(texte);
            }
        }
        {
            let _verrou = self.verrou_config.lock().await;
            let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
            config["options"] = json!(options);
            let provisoire = self.reglages.config.with_extension("json.nouveau");
            std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
            std::fs::rename(&provisoire, &self.reglages.config)?;
        }
        *self.options.lock().unwrap() = options;
        self.noter("ferme", "réglages de l'image modifiés", "");
        if !appliquer {
            return Ok(0);
        }
        let tels: Vec<Arc<Telephone>> = self.telephones.lock().unwrap().iter().filter(|t| t.voulu()).cloned().collect();
        for t in &tels { t.fermer(); }
        let fin = Instant::now() + Duration::from_secs(25);
        while Instant::now() < fin && tels.iter().any(|t| t.etat.lock().unwrap().pid.is_some()) {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        for t in &tels {
            t.prioritaire.store(true, std::sync::atomic::Ordering::SeqCst);
            t.ouvrir();
        }
        Ok(tels.len())
    }

    pub fn trouver(&self, cle: &str) -> Option<Arc<Telephone>> {
        let cle = cle.trim();
        self.telephones.lock().unwrap().iter().find(|t| t.nom() == cle || t.udid == cle || cle_de(cle) == t.cle).cloned()
    }

    pub(crate) fn signer_auto(&self) -> bool {
        self.signer_auto.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn mode_dev_auto(&self) -> bool {
        self.mode_dev_auto.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Le profil de WDA couvre-t-il cet iPhone ? None : on ne sait pas (pas de wda.ipa lisible).
    pub(crate) fn wda_couvre(&self, cle: &str) -> Option<bool> {
        signature::couverts(self).map(|c| c.contains(cle))
    }

    pub fn resume(&self) -> Value {
        let tels: Vec<Value> = self.telephones.lock().unwrap().iter().map(|t| t.resume(self)).collect();
        let journal: Vec<Value> = {
            let ev = self.evenements.lock().unwrap();
            ev.iter().skip(ev.len().saturating_sub(50)).cloned().collect()
        };
        json!({
            "telephones": tels,
            "file": *self.en_file.lock().unwrap(),
            "nouveaux": *self.adoptions.lock().unwrap(),
            "video_defaut": self.video_defaut(),
            "repos_s": self.repos.lock().unwrap().as_secs(),
            "relance_decharge": json!({"active": self.relance_decharge.lock().unwrap().0, "seuil": self.relance_decharge.lock().unwrap().1}),
            "reglages_video": self.reglages_video(),
            "attente_apple": *self.attente_apple.lock().unwrap(),
            "signer_auto": self.signer_auto(),
            // profil de WDA de la ferme : l'app affiche jusqu'à quand chaque iPhone couvert est signé
            "profil_wda": signature::profil(self),
            "wda_maj_auto": self.wda_maj_auto.load(std::sync::atomic::Ordering::Relaxed),
            // lien iCloud du raccourci « ios-scrcpy » de l'utilisateur (créé depuis son Mac), installé par les sessions
            "raccourci_icloud": self.raccourci_icloud.lock().unwrap().clone(),
            // Wi-Fi de base posé sur chaque iPhone par un profil : son nom, et si un mot de passe est gardé (jamais lui)
            "wifi": self.wifi.lock().unwrap().clone(),
            // image développeur présente sur cette machine (sans elle, aucun iPhone ne démarre) : l'app prévient sinon
            "image_dev": scx_device::image_presente(&self.reglages.images),
            "mode_dev_auto": self.mode_dev_auto(),
            "oublier_debranches": self.oublier_debranches.load(std::sync::atomic::Ordering::Relaxed),
            // version du code de la ferme : l'app propose la mise à jour quand elle diffère de la sienne
            "empreinte": env!("SCX_EMPREINTE"),
            "arrivees": *self.historique.lock().unwrap(),
            "machine": charge_machine(),
            "setup": self.setup.resume(),
            // version web de l'app servie par la ferme (/app/), jeton à ajouter : #jeton=…
            "site": self.site,
            "systeme": std::env::consts::OS,
            // QuickTime passe par la session Python (V1), et demande qvh sous Linux (macOS le fait seul)
            "quicktime": python_manquant(&self.reglages).is_none()
                && (cfg!(target_os = "macos") || std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("qvh").is_file()))),
            // Le code des iPhones est-il enregistré sur cette machine ? (jamais son contenu)
            "fichier_code": self.fichier_code.as_ref().map(|f| f.display().to_string()),
            "code": self.fichier_code.as_ref().is_some_and(|f| std::fs::metadata(f).is_ok_and(|m| m.len() > 0)),
            // Modes vidéo de la session Rust ; les autres demandent la V1 (Python, ios_scrcpy.py) sur la machine
            "modes_rust": MODES_RUST,
            // la ferme note elle-même les iPhones qu'elle ouvre en s'arrêtant (reprise.json) : le script de mise
            // à jour n'a plus à les ouvrir ni à les noter
            "reprise_auto": true,
            "python": self.python_present(),
            // Tunnels go-ios des sessions Python (null : aucune session Python ne s'en sert)
            "tunnel_go_ios": self.etat_tunnels_resume(),
            "journal": journal,
        })
    }

    /// Python et ios_scrcpy.py présents (sessions Python possibles).
    fn python_present(&self) -> bool {
        self.reglages.python.is_file() && self.reglages.script.is_file()
    }

    /// Pourquoi une session Python ne peut pas démarrer ici (Python ou ios_scrcpy.py absents), sinon None.
    fn python_manquant(&self) -> Option<String> {
        python_manquant(&self.reglages)
    }

    fn etat_tunnels_resume(&self) -> Value {
        let e = self.etat_tunnels.lock().unwrap();
        if e.is_empty() {
            return Value::Null;
        }
        let mut ports: Vec<_> = e.iter().collect();
        ports.sort_by_key(|(p, _)| **p);
        json!(ports.into_iter().map(|(_, v)| v.clone()).collect::<Vec<_>>())
    }

    /// Suit usbmuxd une fois par seconde pour tous les iPhones (une seule question à la fois).
    async fn suivre_usb(self: Arc<Self>) {
        while !self.arrete() {
            self.lire_usb().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    /// Un coup d'œil à usbmuxd : les iPhones branchés (None s'il ne répond pas).
    async fn lire_usb(&self) {
        {
            let vus = match tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await {
                Ok(Ok(liste)) => {
                    let mut ids = self.ids_usb.lock().unwrap();
                    for i in &liste {
                        let cle = cle_de(&i.udid);
                        if ids.insert(cle.clone(), i.id_usb).is_some_and(|avant| avant != i.id_usb) {
                            // débranché et rebranché si vite qu'on ne l'a pas vu absent : sa session est morte quand même
                            if let Some(t) = self.telephones.lock().unwrap().iter().find(|t| t.cle == cle) {
                                t.etat.lock().unwrap().absent_depuis.get_or_insert_with(Instant::now);
                            }
                        }
                    }
                    let mut vus: HashSet<String> = liste.iter().map(|i| cle_de(&i.udid)).collect();
                    for t in self.telephones.lock().unwrap().iter() {
                        if vus.contains(&t.cle) {
                            t.sur_cable();
                        } else if t.par_wifi.load(Ordering::Relaxed) {
                            ids.insert(t.cle.clone(), scx_device::sans_fil::SANS_CABLE);
                            vus.insert(t.cle.clone());
                        }
                    }
                    Some(vus)
                }
                _ => None,
            };
            retenir_liste(&mut self.branches.lock().unwrap(), vus);
        }
    }

    /// Lance tout et sert l'API jusqu'à Ctrl+C ou SIGTERM ; arrête alors les sessions poliment.
    /// Sessions d'une ferme d'avant encore en vie (arrêt plus long que le délai de systemd, plantage : avec
    /// KillMode=process, systemd ne les tue plus) : fermées poliment avant tout démarrage, sinon la nouvelle session
    /// trouve son port pris. Les gardiens de WDA restent : la nouvelle session se rebranche sur leur WDA.
    /// Windows : rien à faire, une session s'y arrête d'elle-même quand la ferme disparaît (son entrée se ferme).
    #[cfg(not(unix))]
    async fn fermer_sessions_orphelines(&self) {}
    #[cfg(unix)]
    async fn fermer_sessions_orphelines(&self) {
        let Ok(ps) = tokio::process::Command::new("ps").args(["-A", "-o", "pid=,pgid=,args="]).output().await else { return };
        let jetons: Vec<(String, String)> = self.telephones.lock().unwrap().iter().map(|t| (t.nom(), t.jeton.clone())).collect();
        let restes = sessions_orphelines(&String::from_utf8_lossy(&ps.stdout), &jetons, std::process::id());
        for (nom, pid, _) in &restes {
            unsafe { libc::kill(*pid, libc::SIGTERM) };
            self.noter(nom, "session d'une ferme d'avant encore en vie", "fermée avant la reprise");
        }
        let fin = Instant::now() + ARRET_MAX;
        while Instant::now() < fin && restes.iter().any(|(_, pid, _)| unsafe { libc::kill(*pid, 0) } == 0) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        for (_, pid, pgid) in &restes {
            if unsafe { libc::kill(*pid, 0) } == 0 {
                // son propre groupe (lancée par la ferme) : ce qu'elle a lancé part avec elle, pas les gardiens
                if pgid == pid { unsafe { libc::killpg(*pgid, libc::SIGKILL) }; } else { unsafe { libc::kill(*pid, libc::SIGKILL) }; }
            }
        }
    }

    pub async fn servir(self: Arc<Self>) -> Result<()> {
        self.fermer_sessions_orphelines().await;
        // Un premier relevé avant tout démarrage : sans lui, chaque iPhone de ferme.json, même débranché, lançait
        // sa session au démarrage de la ferme (état USB encore inconnu).
        self.lire_usb().await;
        tokio::spawn(self.clone().suivre_usb());
        livree::verifier(&self).await;
        // Avant tout démarrage : les iPhones absents du profil de WDA attendent Apple au lieu d'échouer.
        signature::examiner(&self).await;
        tokio::spawn(signature::boucle(self.clone()));
        let tels: Vec<_> = self.telephones.lock().unwrap().clone();
        for t in tels {
            t.reprendre_proxy();
            t.reprendre_tunnel();
            tokio::spawn(t.boucle(self.clone()));
        }
        tokio::spawn(mesures::boucle(self.clone()));
        tokio::spawn(self.clone().oublier_les_debranches());
        tokio::spawn(sans_fil::boucle(self.clone()));
        tokio::spawn(tunnel::boucle(self.clone()));
        tokio::spawn(vpn::boucle(self.clone()));
        if self.adopter_nouveaux {
            tokio::spawn(adoption::boucle(self.clone()));
        }
        let ecouteur = http::ecouter(&self.reglages.ecoute_api, self.reglages.port_api).await?;
        if let Some(ecart) = self.https {
            let p = self.reglages.port_api;
            if let Err(e) = https::servir(p + ecart, p).await {
                self.noter("ferme", &format!("https du site pas ouvert : {e:#}"), "");
            }
        }
        let nombre = self.telephones.lock().unwrap().len();
        println!(
            "Ferme : {nombre} iPhone(s). API : http://{}:{}/api/ferme?jeton=…",
            if self.reglages.ecoute_api == "0.0.0.0" { "127.0.0.1" } else { &self.reglages.ecoute_api },
            self.reglages.port_api
        );
        let api = {
            let chef = self.clone();
            tokio::spawn(async move {
                loop {
                    let Ok((mut flux, _)) = ecouteur.accept().await else { continue };
                    let chef = chef.clone();
                    tokio::spawn(async move { chef.servir_requete(&mut flux).await });
                }
            })
        };
        scx_device::systeme::arret_demande().await?;
        // Plus de déverrouillage de tous les iPhones prêts à l'arrêt (fait jusqu'en 2.1.11 pour la reprise) : tous
        // allumés en même temps, des iPhones ouvraient Wallet. Les sessions relancées reprennent des iPhones
        // verrouillés tant que leur WDA tourne encore : la session suivante s'y rebranche. Les gardiens de WDA doivent
        // donc survivre à l'arrêt (KillMode=process dans le service) : tués avec la ferme (KillMode=mixed, 2.1.19 du
        // 2026-12-13), les iPhones verrouillés finissaient « en panne », iOS refusant d'y relancer WDA.
        println!("Arrêt de la ferme : sessions fermées poliment…");
        self.arret.store(true, Ordering::Relaxed);
        self.arret_signal.notify_waiters();
        api.abort();
        let tels: Vec<_> = self.telephones.lock().unwrap().clone();
        for t in &tels {
            t.reveil.notify_one();
        }
        // Chaque tâche ferme sa session ; on leur laisse le temps de l'arrêt poli.
        let fin = Instant::now() + ARRET_MAX + Duration::from_secs(6);
        while Instant::now() < fin && tels.iter().any(|t| t.etat.lock().unwrap().pid.is_some()) {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // les sessions Python parties, leur tunnel go-ios s'arrête aussi
        tunnel::tout_arreter(&self).await;
        Ok(())
    }

    async fn servir_requete(self: &Arc<Self>, flux: &mut tokio::net::TcpStream) {
        let requete = match tokio::time::timeout(Duration::from_secs(10), http::lire_requete(flux)).await {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => return http::repondre(flux, 400, &json!({"erreur": e.to_string()})).await,
            Err(_) => return,
        };
        // Version web de l'app : pages sans secret, servies sans jeton (la page le demande, puis le joint à l'API)
        if requete.methode == "GET"
            && let Some(reponse) = site::reponse(&requete.chemin)
        {
            use tokio::io::AsyncWriteExt;
            let _ = flux.write_all(&reponse).await;
            return;
        }
        if !self.reglages.jeton_api.is_empty() && !http::egaux(&requete.jeton, &self.reglages.jeton_api) {
            return http::repondre(flux, 403, &json!({"erreur": "jeton"})).await;
        }
        match (requete.methode.as_str(), requete.chemin.as_str()) {
            ("GET", "/api/ferme") => http::repondre(flux, 200, &self.resume()).await,
            ("POST", "/api/redemander_confiance") => {
                let udid = requete.corps.get("udid").and_then(|t| t.as_str()).unwrap_or_default().to_owned();
                if adoption::redemander_confiance(&cle_de(&udid)) {
                    http::repondre(flux, 200, &json!({"ok": true})).await
                } else {
                    http::repondre(flux, 404, &json!({"erreur": "cet iPhone n'attend pas « Se fier »"})).await
                }
            }
            ("POST", chemin @ ("/api/adopter" | "/api/ignorer")) => {
                let udid = requete.corps.get("udid").and_then(|t| t.as_str()).unwrap_or_default().to_owned();
                let cle = cle_de(&udid);
                if !self.adoptions.lock().unwrap().contains_key(&cle) {
                    return http::repondre(flux, 404, &json!({"erreur": "cet iPhone n'attend pas d'accord"})).await;
                }
                if chemin == "/api/adopter" {
                    self.acceptes.lock().unwrap().insert(cle.clone());
                    self.adoptions.lock().unwrap().remove(&cle); // repris au prochain passage, cette fois accepté
                    self.noter(&udid, "ajout à la ferme accepté depuis l'app", "");
                    http::repondre(flux, 200, &json!({"ok": true})).await
                } else {
                    match self.ignorer_pour_toujours(&udid).await {
                        Ok(()) => http::repondre(flux, 200, &json!({"ok": true})).await,
                        Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                    }
                }
            }
            ("GET", "/") => http::repondre(flux, 200, &json!({"ferme": "scx", "api": ["/api/ferme", "/api/ouvrir",
                "/api/fermer", "/api/deverrouiller", "/api/verrouiller"]})).await,
            ("POST", chemin @ ("/api/ouvrir" | "/api/fermer" | "/api/deverrouiller" | "/api/verrouiller")) => {
                let cible = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default().to_owned();
                let tels: Vec<Arc<Telephone>> = if cible == "*" {
                    self.telephones.lock().unwrap().clone()
                } else {
                    self.trouver(&cible).into_iter().collect()
                };
                if tels.is_empty() {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {cible}")})).await;
                }
                // iPhones qui ne se sont pas ouverts, avec la raison
                let mut rates: Vec<Value> = Vec::new();
                match chemin {
                    "/api/deverrouiller" | "/api/verrouiller" => {
                        for t in &tels {
                            if t.etat.lock().unwrap().etat != "prêt" {
                                continue;
                            }
                            if chemin == "/api/deverrouiller" {
                                // gardé déverrouillé « duree » s (une heure au plus) ; sans durée, le temps du repos, comme
                                // après tout autre usage (300 s avant : 6 min ouvert sans personne)
                                let repos = self.repos.lock().unwrap().as_secs_f64();
                                let duree = requete.corps.get("duree").and_then(|d| d.as_f64()).unwrap_or(repos).clamp(0.0, 3600.0);
                                {
                                    let mut e = t.etat.lock().unwrap();
                                    e.garder_jusqua = Some(Instant::now() + Duration::from_secs_f64(duree));
                                    e.ouvertures_ratees = 0;
                                }
                                if let Some(m) = t.deverrouiller(true).await {
                                    rates.push(json!({"nom": t.nom(), "erreur": m}));
                                }
                            } else {
                                t.etat.lock().unwrap().garder_jusqua = None;
                                t.verrouiller().await;
                            }
                        }
                    }
                    _ => {
                        for t in &tels {
                            if chemin == "/api/ouvrir" {
                                // un seul : quelqu'un le veut ; « tous » ne réveille pas ceux qui n'ont pas de câble
                                if tels.len() == 1 {
                                    t.passer_par_le_wifi();
                                }
                                t.ouvrir()
                            } else {
                                t.fermer()
                            }
                        }
                        let attendre = requete.corps.get("attendre");
                        if chemin == "/api/ouvrir" && tels.len() == 1 && attendre.is_some_and(|a| a.as_bool() != Some(false)) {
                            let secondes = attendre.and_then(|a| a.as_f64()).unwrap_or(120.0).clamp(0.0, 300.0);
                            let fin = Instant::now() + Duration::from_secs_f64(secondes);
                            let t = &tels[0];
                            while Instant::now() < fin {
                                let fini = {
                                    let e = t.etat.lock().unwrap();
                                    e.etat == "prêt" || !e.voulu
                                };
                                if fini {
                                    break;
                                }
                                tokio::time::sleep(Duration::from_millis(500)).await;
                            }
                        }
                    }
                }
                let resumes: Vec<Value> = tels.iter().map(|t| t.resume(self)).collect();
                http::repondre(flux, 200, &json!({"telephones": resumes, "rates": rates})).await
            }
            // Relancer la session d'un iPhone (arrêt propre puis redémarrage) ou sa prise USB (comme un rebranchement)
            ("POST", chemin @ ("/api/icones_lire" | "/api/icones_ecrire")) => {
                // Organisation de l'écran d'accueil : copiée d'un iPhone, collée sur un autre (même d'une autre machine)
                let cible = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default().to_owned();
                let Some(t) = self.trouver(&cible) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {cible}")})).await;
                };
                let travail = async {
                    let liste = tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await.map_err(|_| anyhow::anyhow!("liste USB sans réponse"))??;
                    let iphone = liste.into_iter().find(|i| cle_de(&i.udid) == t.cle).ok_or_else(|| anyhow::anyhow!("{} n'est pas sur l'USB", t.nom()))?;
                    if chemin == "/api/icones_lire" {
                        let xml = iphone.icones().await?;
                        Ok::<Value, anyhow::Error>(json!({"ok": true, "plist": xml}))
                    } else {
                        let xml = requete.corps.get("plist").and_then(|p| p.as_str()).unwrap_or_default();
                        iphone.ranger_icones(xml).await?;
                        Ok(json!({"ok": true, "message": "Écran d'accueil rangé"}))
                    }
                };
                return match tokio::time::timeout(Duration::from_secs(30), travail).await {
                    Ok(Ok(v)) => {
                        if chemin == "/api/icones_ecrire" {
                            self.noter(&t.nom(), "écran d'accueil rangé depuis l'app", "");
                        }
                        http::repondre(flux, 200, &v).await
                    }
                    Ok(Err(e)) => http::repondre(flux, 500, &json!({"erreur": format!("Écran d'accueil : {e:#}")})).await,
                    Err(_) => http::repondre(flux, 500, &json!({"erreur": "Écran d'accueil : pas de réponse de l'iPhone en 30 s"})).await,
                };
            }
            ("POST", chemin @ ("/api/relancer_session" | "/api/relancer_usb")) => {
                let cible = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default().to_owned();
                let Some(t) = self.trouver(&cible) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {cible}")})).await;
                };
                if chemin == "/api/relancer_session" {
                    t.relancer_session().await;
                    self.noter(&t.nom(), "session relancée depuis l'app", "");
                    return http::repondre(flux, 200, &json!({"ok": true, "message": "Session relancée"})).await;
                }
                // Comme un débranchement-rebranchement (sysfs sous Linux, usb-reset sous macOS), sans Python
                let (ok, texte) = match tokio::time::timeout(Duration::from_secs(40), usb::relancer_prise(&t.udid)).await {
                    Ok(Ok(m)) => (true, m),
                    Ok(Err(e)) => (false, format!("{e:#}")),
                    Err(_) => (false, "pas de réponse en 40 s".into()),
                };
                self.noter(&t.nom(), "prise USB relancée depuis l'app", &texte);
                return http::repondre(flux, if ok { 200 } else { 500 }, &json!({"ok": ok, "message": if ok { "Prise USB relancée : l'iPhone se reconnecte".to_owned() } else { texte }})).await;
            }
            (_, chemin) if chemin.starts_with("/api/setup") => setup::servir(self, &requete, flux).await,
            ("POST", "/api/repos") => {
                let Some(sec) = requete.corps.get("secondes").and_then(|v| v.as_f64()).filter(|v| (0.0..=86400.0).contains(v)) else {
                    return http::repondre(flux, 400, &json!({"erreur": "délai invalide (0 à 86400 s)"})).await;
                };
                let ecrit: Result<()> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    config["repos"] = json!(sec);
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(())
                }
                .await;
                match ecrit {
                    Ok(()) => {
                        *self.repos.lock().unwrap() = Duration::from_secs_f64(sec);
                        self.noter("ferme", &format!("verrouillage au repos : {}", if sec == 0.0 { "jamais".into() } else { format!("{sec} s") }), "");
                        http::repondre(flux, 200, &json!({"repos_s": sec})).await
                    }
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/relance_decharge") => {
                let active = requete.corps.get("active").and_then(|v| v.as_bool()).unwrap_or(false);
                let Some(seuil) = requete.corps.get("seuil").and_then(|v| v.as_f64()).filter(|v| (1.0..=95.0).contains(v)) else {
                    return http::repondre(flux, 400, &json!({"erreur": "seuil invalide (1 à 95 %)"})).await;
                };
                let ecrit: Result<()> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    config["relance_decharge"] = json!({"active": active, "seuil": seuil});
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(())
                }
                .await;
                match ecrit {
                    Ok(()) => {
                        *self.relance_decharge.lock().unwrap() = (active, seuil);
                        self.noter("ferme", &if active { format!("relance USB automatique d'un iPhone qui se décharge : sous {seuil} %") } else { "relance USB automatique coupée".into() }, "");
                        http::repondre(flux, 200, &json!({"active": active, "seuil": seuil})).await
                    }
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/reglages_video") => {
                let appliquer = requete.corps.get("appliquer").and_then(|v| v.as_bool()).unwrap_or(false);
                let reglages = requete.corps.get("reglages").cloned().unwrap_or_default();
                match self.regler_reglages_video(&reglages, appliquer).await {
                    Ok(n) => http::repondre(flux, 200, &json!({"relances": n, "reglages_video": self.reglages_video()})).await,
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/raccourci_icloud") => {
                let lien = requete.corps.get("lien").and_then(|t| t.as_str()).unwrap_or_default().trim().to_owned();
                let valide = lien.strip_prefix("https://www.icloud.com/shortcuts/").is_some_and(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()));
                if !valide && !lien.is_empty() {
                    return http::repondre(flux, 400, &json!({"erreur": "lien iCloud de raccourci attendu (https://www.icloud.com/shortcuts/…)"})).await;
                }
                let ecrit: Result<()> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    if lien.is_empty() {
                        config.as_object_mut().map(|o| o.remove("raccourci_icloud"));
                    } else {
                        config["raccourci_icloud"] = json!(lien);
                    }
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(())
                }
                .await;
                match ecrit {
                    Ok(()) => {
                        *self.raccourci_icloud.lock().unwrap() = (!lien.is_empty()).then(|| lien.clone());
                        self.noter("ferme", if lien.is_empty() { "lien du raccourci retiré" } else { "lien du raccourci enregistré" }, "");
                        http::repondre(flux, 200, &json!({"raccourci_icloud": if lien.is_empty() { Value::Null } else { json!(lien) }})).await
                    }
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/wifi_proxy") => {
                // Proxy du Wi-Fi des iPhones : celui du serveur (sans udid) ou celui d'un iPhone (udid ; null : celui du
                // serveur, {"aucun": true} : sans proxy). Mot de passe absent : celui déjà gardé pour ce proxy.
                let udid = requete.corps.get("udid").and_then(|u| u.as_str()).unwrap_or_default().to_owned();
                let demande = requete.corps.get("proxy").cloned().unwrap_or(Value::Null);
                if let Err(e) = proxy_valide(&demande) {
                    return http::repondre(flux, 400, &json!({"erreur": e})).await;
                }
                let ecrit: Result<Value> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    if !config["wifi"].is_object() {
                        anyhow::bail!("règle d'abord le Wi-Fi des iPhones : le proxy s'applique à ce réseau");
                    }
                    let ancien = if udid.is_empty() { config["wifi"]["proxy"].clone() } else { config["wifi"]["proxys"][&udid].clone() };
                    let mut nouveau = demande.clone();
                    if nouveau.is_object() && nouveau.get("mdp").is_none() && nouveau.get("aucun").is_none()
                        && ancien.get("hote") == nouveau.get("hote") && ancien.get("utilisateur") == nouveau.get("utilisateur") {
                        if let Some(m) = ancien.get("mdp") {
                            nouveau["mdp"] = m.clone();
                        }
                    }
                    let w = config["wifi"].as_object_mut().unwrap();
                    if udid.is_empty() {
                        if nouveau.is_null() { w.remove("proxy"); } else { w.insert("proxy".into(), nouveau); }
                    } else {
                        let p = w.entry("proxys").or_insert_with(|| json!({}));
                        if let Some(p) = p.as_object_mut() {
                            if nouveau.is_null() { p.remove(&udid); } else { p.insert(udid.clone(), nouveau); }
                        }
                    }
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(wifi_public(config.get("wifi")))
                }
                .await;
                match ecrit {
                    Ok(public) => {
                        *self.wifi.lock().unwrap() = public.clone();
                        let qui = if udid.is_empty() { "du serveur".to_owned() } else { format!("de {}", self.telephones.lock().unwrap().iter().find(|t| t.udid == udid).map(|t| t.nom()).unwrap_or_else(|| udid.clone())) };
                        self.noter("ferme", &format!("proxy Wi-Fi {qui} : {}", proxy_lisible(&demande)), "");
                        http::repondre(flux, 200, &json!({"wifi": public})).await
                    }
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/wifi") => {
                let nom = requete.corps.get("nom").and_then(|t| t.as_str()).unwrap_or_default().trim().to_owned();
                // mot de passe absent : celui déjà gardé pour ce réseau (l'app ne le relit jamais, elle ne peut pas le renvoyer)
                let donne = requete.corps.get("mdp").and_then(|t| t.as_str()).map(str::to_owned);
                if nom.chars().count() > 32 || donne.as_ref().is_some_and(|m| !m.is_empty() && !(8..=63).contains(&m.chars().count())) {
                    return http::repondre(flux, 400, &json!({"erreur": "nom de réseau de 32 caractères au plus, mot de passe de 8 à 63 caractères (ou aucun)"})).await;
                }
                let ecrit: Result<Value> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    if nom.is_empty() {
                        config.as_object_mut().map(|o| o.remove("wifi"));
                    } else {
                        let garde = (config["wifi"]["nom"].as_str() == Some(nom.as_str())).then(|| config["wifi"]["mdp"].as_str().unwrap_or("").to_owned());
                        let mdp = donne.clone().or(garde).unwrap_or_default();
                        // le proxy (du serveur et des iPhones) reste tel quel
                        let mut w = config["wifi"].as_object().cloned().unwrap_or_default();
                        w.insert("nom".into(), json!(nom));
                        w.insert("mdp".into(), json!(mdp));
                        config["wifi"] = Value::Object(w);
                    }
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(wifi_public(config.get("wifi")))
                }
                .await;
                match ecrit {
                    Ok(public) => {
                        *self.wifi.lock().unwrap() = public.clone();
                        self.noter("ferme", &if nom.is_empty() { "Wi-Fi des iPhones retiré".to_owned() } else { format!("Wi-Fi des iPhones : {nom}") }, "");
                        http::repondre(flux, 200, &json!({"wifi": public})).await
                    }
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/video_defaut") => {
                let mode = requete.corps.get("mode").and_then(|t| t.as_str()).unwrap_or_default().trim().to_owned();
                if !MODES_VIDEO.contains(&mode.as_str()) {
                    return http::repondre(flux, 400, &json!({"erreur": "mode vidéo inconnu"})).await;
                }
                let ecrit: Result<()> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    config["video"] = json!(mode);
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(())
                }
                .await;
                match ecrit {
                    Ok(()) => {
                        *self.video_ferme.lock().unwrap() = Some(mode.clone());
                        self.noter("ferme", &format!("image par défaut : {mode}"), "");
                        http::repondre(flux, 200, &json!({"video_defaut": mode})).await
                    }
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            // Faire signer WDA pour cet iPhone (inscription chez Apple, puis re-signature) : quand « signer_auto » est coupé
            ("POST", "/api/signer") => {
                let tel = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default();
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                if self.wda_couvre(&t.cle) == Some(true) {
                    return http::repondre(flux, 200, &json!({"ok": true, "message": "Déjà signé"})).await;
                }
                let maintenant = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
                self.a_signer.lock().unwrap().entry(t.cle.clone()).or_insert(maintenant);
                self.garder_a_signer().await;
                self.noter(&t.nom(), "signature demandée depuis l'app", "inscription chez Apple");
                let chef = self.clone();
                tokio::spawn(async move { signature::examiner(&chef).await });
                http::repondre(flux, 200, &json!({"ok": true, "message": "Signature lancée : inscription chez Apple"})).await
            }
            ("POST", chemin @ ("/api/signer_auto" | "/api/mode_dev_auto" | "/api/oublier_debranches" | "/api/wda_maj_auto")) => {
                let cle = chemin.trim_start_matches("/api/");
                let actif = requete.corps.get("actif").and_then(|t| t.as_bool()).unwrap_or(true);
                let ecrit: Result<()> = async {
                    let _verrou = self.verrou_config.lock().await;
                    let mut config: Value = serde_json::from_slice(&std::fs::read(&self.reglages.config)?)?;
                    config[cle] = json!(actif);
                    let provisoire = self.reglages.config.with_extension("json.nouveau");
                    std::fs::write(&provisoire, serde_json::to_vec_pretty(&config)?)?;
                    std::fs::rename(&provisoire, &self.reglages.config)?;
                    Ok(())
                }
                .await;
                match ecrit {
                    Ok(()) => {
                        let texte = if cle == "signer_auto" {
                            self.signer_auto.store(actif, std::sync::atomic::Ordering::Relaxed);
                            if actif { "nouveaux iPhones signés d'office" } else { "nouveaux iPhones signés seulement à la demande" }
                        } else if cle == "wda_maj_auto" {
                            self.wda_maj_auto.store(actif, std::sync::atomic::Ordering::Relaxed);
                            if actif { "WDA mis à jour d'office sur les iPhones" } else { "WDA mis à jour sur les iPhones seulement à la demande" }
                        } else if cle == "oublier_debranches" {
                            self.oublier_debranches.store(actif, std::sync::atomic::Ordering::Relaxed);
                            if actif { "iPhones débranchés plus de 10 min retirés d'office" } else { "iPhones débranchés gardés" }
                        } else {
                            self.mode_dev_auto.store(actif, std::sync::atomic::Ordering::Relaxed);
                            if actif { "mode développeur des nouveaux iPhones activé à distance quand iOS le permet" } else { "mode développeur des nouveaux iPhones activé à la main" }
                        };
                        self.noter("ferme", texte, "");
                        http::repondre(flux, 200, &json!({cle: actif})).await
                    }
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/video_tous") => {
                let mode = requete.corps.get("mode").and_then(|t| t.as_str()).unwrap_or_default();
                match self.regler_video_tous(mode).await {
                    Ok(n) => http::repondre(flux, 200, &json!({"relances": n})).await,
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/video") => {
                let tel = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default();
                let mode = requete.corps.get("mode").and_then(|t| t.as_str()).unwrap_or_default();
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                match self.regler_video(&t, mode).await {
                    Ok(a_chaud) => {
                        let mut r = t.resume(self);
                        r["a_chaud"] = json!(a_chaud);
                        http::repondre(flux, 200, &r).await
                    }
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/retirer") => {
                let tel = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default();
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                match self.retirer(&t).await {
                    Ok(()) => http::repondre(flux, 200, &json!({"ok": true})).await,
                    Err(e) => http::repondre(flux, 500, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/proxy_4g") => {
                let tel = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default();
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                match self.proxy_4g(&t, &requete.corps).await {
                    Ok(r) => http::repondre(flux, 200, &r).await,
                    Err(e) => http::repondre(flux, 502, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/tunnel") => {
                let tel = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default();
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                match self.tunnel(&t, &requete.corps).await {
                    Ok(r) => http::repondre(flux, 200, &r).await,
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            // iPhone sans câble : le code que la ferme garde, tapé par le Wi-Fi à travers XCTest
            ("POST", "/api/code_distance") => {
                let lire = |c: &str| requete.corps.get(c).and_then(|t| t.as_str()).unwrap_or_default();
                let tel = lire("tel");
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                match self.code_distance(&t, lire("adresse")).await {
                    Ok(m) => http::repondre(flux, 200, &json!({"ok": true, "message": m})).await,
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("POST", "/api/renommer") => {
                let tel = requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default();
                let nom = requete.corps.get("nom").and_then(|t| t.as_str()).unwrap_or_default();
                let Some(t) = self.trouver(tel) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {tel}")})).await;
                };
                match self.renommer(&t, nom).await {
                    Ok(()) => http::repondre(flux, 200, &t.resume(self)).await,
                    Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
                }
            }
            ("GET", chemin @ ("/api/vignette" | "/api/infos" | "/api/capture"))
            | ("POST", chemin @ ("/api/relancer" | "/api/tester" | "/api/bouton" | "/api/outil" | "/api/redemarrer_tel" | "/api/preparer")) => {
                let nom = if requete.tel.is_empty() {
                    requete.corps.get("tel").and_then(|t| t.as_str()).unwrap_or_default().to_owned()
                } else {
                    requete.tel.clone()
                };
                let Some(t) = self.trouver(&nom) else {
                    return http::repondre(flux, 404, &json!({"erreur": format!("téléphone inconnu : {nom}")})).await;
                };
                if t.etat.lock().unwrap().etat != "prêt" {
                    return http::repondre(flux, 409, &json!({"erreur": "pas prêt"})).await;
                }
                match chemin {
                    // Image de l'écran (PNG de WDA), pour les vignettes et la fiche
                    "/api/vignette" => match http::appel_session_brut(t.port(), &t.jeton, "/vignette.jpg", Duration::from_secs(8)).await {
                        Ok((200, type_, octets)) => http::repondre_octets(flux, &type_, &octets).await,
                        Ok((code, _, _)) => http::repondre(flux, 502, &json!({"erreur": format!("capture : HTTP {code}")})).await,
                        Err(e) => http::repondre(flux, 502, &json!({"erreur": format!("{e:#}")})).await,
                    },
                    // Capture d'écran en pleine résolution (PNG), pour l'enregistrer sur l'ordinateur
                    "/api/capture" => match http::appel_session_brut(t.port(), &t.jeton, "/capture.png", Duration::from_secs(30)).await {
                        Ok((200, type_, octets)) => http::repondre_octets(flux, &type_, &octets).await,
                        Ok((code, _, _)) => http::repondre(flux, 502, &json!({"erreur": format!("capture : HTTP {code}")})).await,
                        Err(e) => http::repondre(flux, 502, &json!({"erreur": format!("{e:#}")})).await,
                    },
                    // Boîte à outils (apps, presse-papiers, rotation, position), redémarrage, préparation
                    "/api/outil" | "/api/redemarrer_tel" | "/api/preparer" => {
                        let (route, delai) = match chemin {
                            "/api/outil" => ("/outil", 60),
                            "/api/redemarrer_tel" => ("/redemarrer", 40),
                            _ => ("/preparer", 300),
                        };
                        if route != "/outil" {
                            self.noter(&t.nom(), if route == "/redemarrer" { "redémarrage demandé depuis l'app" } else { "préparation demandée depuis l'app" }, "");
                        }
                        t.etat.lock().unwrap().dernier_usage = Instant::now();
                        let mut corps = requete.corps.clone();
                        if let Some(o) = corps.as_object_mut() {
                            o.remove("tel");
                        }
                        match http::appel_session_code(t.port(), &t.jeton, route, &corps, Duration::from_secs(delai)).await {
                            Ok((code, v)) => http::repondre(flux, if code == 200 { 200 } else { 502 }, &v).await,
                            Err(e) => http::repondre(flux, 502, &json!({"erreur": format!("{e:#}")})).await,
                        }
                    }
                    "/api/infos" => match http::appel_session(t.port(), &t.jeton, "/infos", None, Duration::from_secs(8)).await {
                        Ok(v) => http::repondre(flux, 200, &v).await,
                        Err(e) => http::repondre(flux, 502, &json!({"erreur": format!("{e:#}")})).await,
                    },
                    "/api/relancer" => {
                        self.noter(&t.nom(), "WDA relancé à la demande", "");
                        match http::appel_session(t.port(), &t.jeton, "/relancer", Some(&json!({})), Duration::from_secs(60)).await {
                            Ok(v) => http::repondre(flux, 200, &v).await,
                            Err(e) => http::repondre(flux, 502, &json!({"erreur": format!("{e:#}")})).await,
                        }
                    }
                    "/api/bouton" => {
                        let nom = requete.corps.get("nom").and_then(|n| n.as_str()).unwrap_or_default();
                        if !["accueil", "apps", "volumeUp", "volumeDown"].contains(&nom) {
                            return http::repondre(flux, 400, &json!({"erreur": "bouton inconnu"})).await;
                        }
                        t.etat.lock().unwrap().dernier_usage = Instant::now();
                        let ok = t.bouton(nom, 10).await;
                        http::repondre(flux, if ok { 200 } else { 502 }, &json!({"ok": ok})).await
                    }
                    _ => http::repondre(flux, 200, &t.tester(self).await).await,
                }
            }
            _ => http::repondre(flux, 404, &json!({"erreur": "inconnu", "pas_a_jour": true})).await,
        }
    }
}

impl Telephone {
    pub fn nom(&self) -> String {
        self.nom.lock().unwrap().clone()
    }

    /// Où en est le démarrage, d'après le journal de la session depuis son dernier lancement : (étape sur 4, texte).
    fn etape_demarrage(&self) -> (u8, &'static str) {
        let Ok(contenu) = std::fs::read(&self.journal) else { return (1, "lance la session") };
        let fin = String::from_utf8_lossy(&contenu[contenu.len().saturating_sub(6000)..]).into_owned();
        let session = fin.rsplit("===== ").next().unwrap_or("");
        // l'attente peut revenir (USB accepté, puis image refusée) : la dernière des deux lignes l'emporte
        if session.rfind(ATTEND_CODE) > session.rfind(CODE_ACCEPTE) {
            (1, DEVERROUILLE_LE)
        } else if session.contains("pose ton doigt") && !session.contains("doigt HID prêt") {
            (3, "pose ton doigt sur le bouton de l'iPhone, ou retire son empreinte")
        } else if session.contains("Ouvert au réseau") {
            (4, "attend la première image")
        } else if session.contains("iPhone : vidéo") {
            (4, "ouvre l'image de l'écran")
        } else if session.contains("Lancement de WDA") || session.contains("lancement de WDA") {
            (3, "lance WDA sur l'iPhone")
        } else if session.contains("doigt HID") {
            (2, "branche le doigt (HID)")
        } else {
            (1, "se connecte à l'iPhone")
        }
    }

    fn regler(&self, etat: &'static str, message: impl Into<String>) {
        let message = message.into();
        let mut e = self.etat.lock().unwrap();
        e.etape = 0;
        if e.etat != etat || e.message != message {
            e.etat = etat;
            e.message = message;
            e.depuis = Instant::now();
        }
    }

    fn voulu(&self) -> bool {
        self.etat.lock().unwrap().voulu
    }

    pub fn ouvrir(&self) {
        let mut e = self.etat.lock().unwrap();
        e.voulu = true;
        e.parti_ferme = false;
        e.echecs = 0;
        e.attendre_jusqua = None;
        drop(e);
        self.reveil.notify_one();
    }

    pub fn fermer(&self) {
        // sans câble : il redevient « joignable », prêt à être redemandé
        if !self.par_wifi.swap(false, Ordering::Relaxed) {
            self.etat.lock().unwrap().voulu = false;
        }
        self.reveil.notify_one();
    }

    fn url(&self, chef: &Chef) -> String {
        let mut url = chef.modele_url.clone();
        if let Some(objet) = self.config.as_object() {
            // « nom » : celui du moment (renommer ne relit pas la ligne), remplacé plus bas
            for (cle, valeur) in objet.iter().filter(|(cle, _)| *cle != "nom") {
                if let Some(t) = valeur.as_str() {
                    url = url.replace(&format!("{{{cle}}}"), t);
                } else if let Some(n) = valeur.as_i64() {
                    url = url.replace(&format!("{{{cle}}}"), &n.to_string());
                }
            }
        }
        url.replace("{hote}", &chef.hote_public)
            .replace("{port_https}", &(self.port_voulu + chef.https.unwrap_or(0)).to_string())
            .replace("{port}", &self.port().to_string())
            .replace("{jeton}", &self.jeton)
            .replace("{nom}", &self.nom())
            .replace("{udid}", &self.udid)
    }

    fn resume(&self, chef: &Chef) -> Value {
        // celle que la session reçoit vraiment (CoreDevice remplacé sous iOS 27), calculée avant les verrous
        let effective = self.video_effective(chef);
        let moteur = self.moteur(chef).nom();
        let e = self.etat.lock().unwrap();
        let video = if e.etat == "prêt" { self.video_lancee.lock().unwrap().clone().unwrap_or(effective) } else { effective };
        json!({
            "nom": self.nom(), "udid": self.udid, "etat": e.etat, "message": e.message, "etape": e.etape,
            "depuis": e.depuis.elapsed().as_secs(), "voulu": e.voulu, "relances": e.relances,
            "verrouille": !e.deverrouille,
            "regardee": e.regardee && e.etat == "prêt",
            "url": if e.etat == "prêt" { Some(self.url(chef)) } else { None },
            // port où la session écoute sur la machine (l'adresse peut passer par un autre port : Tailscale Serve…)
            "port": self.port(),
            "port_voulu": self.port_voulu,
            "pid": e.pid,
            "mesures": *self.mesures.lock().unwrap(),
            "dernier_test": *self.dernier_test.lock().unwrap(),
            "video": video,
            "video_choisie": self.video.lock().unwrap().is_some(),
            "moteur": moteur,
            // WDA signé pour cet iPhone (null : inconnu) ; signature en cours chez Apple
            "signe": chef.wda_couvre(&self.cle),
            "signature_en_cours": chef.attente_apple.lock().unwrap().contains_key(&self.cle),
            // où en est la signature (étape, état Apple, début, vérifications) : l'app l'affiche en direct
            "signature": chef.attente_apple.lock().unwrap().get(&self.cle).cloned(),
            // CoreDevice essayé sur cet iPhone, sans flux vidéo (iOS 26) : l'app le grise
            "sans_flux_coredevice": self.sans_flux_coredevice.load(std::sync::atomic::Ordering::Relaxed),
            // proxy 4G ouvert (null : fermé), sans son mot de passe (/api/proxy_4g)
            "proxy_4g": self.proxy_resume(),
            // tunnel posé (null : aucun), sans son mot de passe (/api/tunnel)
            "tunnel": self.tunnel_resume(),
            // sans câble : joignable par le Wi-Fi ; session en cours par le Wi-Fi
            "wifi": self.en_wifi_seul(),
            "par_wifi": self.par_wifi.load(Ordering::Relaxed),
        })
    }

    /// Ferme la session, attend qu'elle soit partie (20 s au plus), puis la rouvre.
    pub(crate) async fn relancer_session(&self) {
        self.fermer();
        let fin = Instant::now() + Duration::from_secs(20);
        while Instant::now() < fin && self.etat.lock().unwrap().pid.is_some() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        self.ouvrir();
    }

    /// Attend `duree`, ou moins si on le réveille (ouverture, fermeture, arrêt).
    async fn pause(&self, duree: Duration) {
        tokio::select! {
            _ = tokio::time::sleep(duree) => {}
            _ = self.reveil.notified() => {}
        }
    }

    /// Tests à distance : WDA et doigt (santé de la session), déverrouillage par code (chronométré),
    /// image de l'écran (temps d'une capture).
    async fn tester(&self, chef: &Chef) -> Value {
        let sante = self.sante().await;
        let vrai = |cle: &str| sante.as_ref().and_then(|s| s.get(cle)).and_then(|v| v.as_bool()).unwrap_or(false);
        let (wda, doigt) = (vrai("wda"), vrai("doigt"));
        let debut = Instant::now();
        let deja = self.etat.lock().unwrap().deverrouille;
        if deja {
            self.verrouiller().await;
        }
        self.etat.lock().unwrap().garder_jusqua = Some(Instant::now() + Duration::from_secs(60));
        self.deverrouiller(true).await;
        let deverrouille = self.etat.lock().unwrap().deverrouille;
        let ms_code = debut.elapsed().as_millis() as u64;
        let debut = Instant::now();
        let image = http::appel_session_brut(self.port(), &self.jeton, "/capture.png", Duration::from_secs(8)).await;
        let ms_image = debut.elapsed().as_millis() as u64;
        let image_ok = matches!(image, Ok((200, _, ref o)) if o.len() > 1000);
        chef.noter(
            &self.nom(),
            &format!(
                "tests : WDA {}, doigt {}, déverrouillage {} ({:.1} s), image {} ({ms_image} ms)",
                if wda { "ok" } else { "ÉCHEC" },
                if doigt { "ok" } else { "ÉCHEC" },
                if deverrouille { "ok" } else { "ÉCHEC" },
                ms_code as f64 / 1000.0,
                if image_ok { "ok" } else { "ÉCHEC" }
            ),
            "",
        );
        let resultat = json!({
            "wda": {"ok": wda}, "doigt": {"ok": doigt},
            "deverrouillage": {"ok": deverrouille, "ms": ms_code}, "image": {"ok": image_ok, "ms": ms_image},
            "heure": maintenant_texte(),
        });
        *self.dernier_test.lock().unwrap() = resultat.clone();
        resultat
    }

    async fn sante(&self) -> Option<Value> {
        http::appel_session(self.port(), &self.jeton, "/sante", None, Duration::from_secs(2)).await.ok()
    }

    async fn bouton(&self, nom: &str, delai: u64) -> bool {
        http::appel_session(self.port(), &self.jeton, "/bouton", Some(&json!({"nom": nom})), Duration::from_secs(delai))
            .await
            .is_ok()
    }

    // ---- écran : verrouillé au repos, déverrouillé quand on s'en sert ; WDA reste lancé
    /// Rendu : l'écran est bien éteint. Sinon il reste « à verrouiller » et suivre_usage réessaie.
    async fn verrouiller(&self) -> bool {
        let _ecran = self.ecran.lock().await;
        let ok = self.bouton("verrouiller", 60).await;
        let mut e = self.etat.lock().unwrap();
        e.a_verrouiller = !ok;
        if ok {
            e.deverrouille = false;
            e.verrouille_a = Some(Instant::now());
            e.verrous_rates = 0;
        }
        ok
    }

    /// `force` : demandé par quelqu'un (app, API, test). L'état gardé ici peut être faux (iOS reverrouille seul,
    /// bouton latéral pressé à la main) : l'ordre part quand même, sans risque pour un iPhone déjà ouvert.
    /// Rend l'erreur de l'iPhone s'il ne s'ouvre pas.
    async fn deverrouiller(&self, force: bool) -> Option<String> {
        let _ecran = self.ecran.lock().await;
        self.etat.lock().unwrap().dernier_usage = Instant::now();
        if self.etat.lock().unwrap().deverrouille && !force {
            return None;
        }
        let r = http::appel_session_code(self.port(), &self.jeton, "/bouton", &json!({"nom": "deverrouiller"}), Duration::from_secs(20)).await;
        let erreur = match r {
            Ok((200, _)) => None,
            Ok((c, v)) => Some(v.get("erreur").and_then(|e| e.as_str()).map_or_else(|| format!("HTTP {c}"), str::to_owned)),
            Err(e) => Some(format!("{e:#}")),
        };
        let mut e = self.etat.lock().unwrap();
        match erreur {
            None => {
                e.deverrouille = true;
                e.ouvertures_ratees = 0;
                None
            }
            Some(m) => {
                // « garder déverrouillé » réessayait toutes les 3 s, sans fin (2026-12-24)
                e.ouvertures_ratees += 1;
                if e.ouvertures_ratees >= ESSAIS_OUVERTURE {
                    e.garder_jusqua = None;
                }
                Some(m)
            }
        }
    }

    /// Reverrouille « repos » après le dernier regard ou le dernier geste ; déverrouille si « garder déverrouillé »
    /// est demandé. La ferme ne voit pas tous les déverrouillages (page de la session, automatisation, main) : après
    /// chaque usage, elle demande le verrouillage une fois, sans effet sur un écran déjà éteint.
    async fn suivre_usage(&self, chef: &Chef, s: &Value) {
        let maintenant = Instant::now();
        let vrai = |cle: &str| s.get(cle).and_then(|v| v.as_bool()).unwrap_or(false);
        let nombre = |cle: &str| s.get(cle).and_then(|v| v.as_u64()).unwrap_or(0);
        let regardee = vrai("regardee") || nombre("suiveurs") > 0;
        let (deverrouille, garder) = {
            let mut e = self.etat.lock().unwrap();
            e.regardee = regardee;
            (e.deverrouille, e.garder_jusqua.is_some_and(|g| maintenant < g))
        };
        // Ouvrir un iPhone (fiche, page de la session) ne le déverrouille pas : seulement le bouton, ou « garder
        // déverrouillé » demandé depuis l'app. Regardé, il reste ouvert s'il l'est déjà.
        if garder && !deverrouille {
            self.deverrouiller(false).await;
        }
        let repos = *chef.repos.lock().unwrap();
        {
            let mut e = self.etat.lock().unwrap();
            // une carte affichée dans l'app ne déverrouille rien, mais garde ouvert un iPhone déjà ouvert
            let usage = if regardee || nombre("apercus") > 0 || vrai("occupe") {
                Some(maintenant)
            } else {
                // le dernier geste, sauf notre propre appui de verrouillage (la session le compte aussi)
                let geste = s.get("inactif").and_then(|v| v.as_f64()).and_then(|i| maintenant.checked_sub(Duration::from_secs_f64(i.max(0.0))));
                geste.filter(|g| e.verrouille_a.is_none_or(|v| *g > v + Duration::from_secs(2)))
            };
            if let Some(u) = usage.filter(|u| *u > e.dernier_usage) {
                e.dernier_usage = u;
                e.a_verrouiller = true;
                e.verrous_rates = 0;
            }
            // tenu en main (contact sur l'écran physique, vu par la session) : on peut lire sans toucher, plus de marge
            if let Some(m) = s.get("main").and_then(|v| v.as_u64()).filter(|m| *m < MAIN.as_secs()) {
                e.a_verrouiller = true;
                e.verrous_rates = 0;
                // touché en le branchant (code, « Se fier ») : pas tenu en main, il s'éteint au repos comme les autres
                // (un iPhone branché, déverrouillé et reposé restait allumé 5 min, 2026-12-20)
                let contact = maintenant.checked_sub(Duration::from_secs(m)).unwrap_or(maintenant);
                if contact > e.lance_a + BRANCHEMENT {
                    return;
                }
                e.dernier_usage = e.dernier_usage.max(contact);
            }
            // branché à l'instant puis reposé : 15 s après le dernier toucher, pas une minute (2026-12-20)
            let repos = if e.branche_a.is_some_and(|b| e.dernier_usage < b + BRANCHEMENT) { repos.min(REPOS_BRANCHE) } else { repos };
            if garder || repos.is_zero() || !(e.deverrouille || e.a_verrouiller) || maintenant.saturating_duration_since(e.dernier_usage) < repos {
                return;
            }
        }
        if self.verrouiller().await {
            return;
        }
        let rates = {
            let mut e = self.etat.lock().unwrap();
            e.dernier_usage = Instant::now(); // prochain essai dans « repos »
            e.verrous_rates += 1;
            if e.verrous_rates >= VERROUS_RATES_MAX {
                e.a_verrouiller = false;
                e.deverrouille = false;
            }
            e.verrous_rates
        };
        if rates == 1 {
            chef.noter(&self.nom(), "verrouillage au repos raté : l'écran reste allumé", &format!("nouvel essai dans {} s", repos.as_secs()));
        } else if rates == VERROUS_RATES_MAX {
            chef.noter(&self.nom(), &format!("verrouillage au repos raté {rates} fois"), "plus d'essai avant le prochain usage : verrouille-le à la main");
        }
    }

    /// Mode vidéo retenu : celui du téléphone, sinon celui de la ferme.
    fn video_effective(&self, chef: &Chef) -> String {
        let video = self.video.lock().unwrap().clone().unwrap_or_else(|| chef.video_defaut());
        // Flux CoreDevice : seulement à partir d'iOS 27 (iPhone XR en 18.7, iPhone 12 mini en 26.6 : « pas de flux vidéo
        // CoreDevice » ; le même 12 mini en 27.2 filme).
        // Version connue plus ancienne : WDA s'il y a un WDA signé, sinon des captures.
        // WDA seulement pour un iPhone que son profil couvre (signé) : sinon CoreDevice, qui marche sans signature
        // (iOS 27 ou plus), ou des captures ; il repasse en WDA une fois signé (signature::suivre le relance).
        let signe = chef.wda_couvre(&self.cle) != Some(false);
        let ios27 = if self.sans_flux_coredevice.load(std::sync::atomic::Ordering::Relaxed) {
            Some(false)
        } else {
            self.ios_majeur().map(|n| n >= 27)
        };
        if video == "coredevice" && ios27 == Some(false) {
            return if signe && scx_signature::iphones_du_profil_ipa(&chef.reglages.ipa_wda).is_ok() { "wda" } else { "captures" }.into();
        }
        // sans WDA : CoreDevice par défaut (même tant que la version d'iOS n'est pas connue) ; les captures en
        // dernier recours, seulement quand CoreDevice est connu pour ne pas filmer
        if video == "wda" && !signe {
            return if ios27 == Some(false) { "captures" } else { "coredevice" }.into();
        }
        video
    }

    /// Passé en captures (1 image/s) alors que son iOS sait filmer : juste après le montage de l'image développeur,
    /// un iPhone en iOS 27 répond parfois « pas de flux », et il restait à 1 image/s jusqu'au débranchement.
    fn flux_a_reessayer(&self) -> bool {
        self.sans_flux_coredevice.load(std::sync::atomic::Ordering::Relaxed) && self.ios_majeur().is_some_and(|n| n >= 27)
    }

    /// Redemande le flux CoreDevice à la session en marche ; elle ne change rien si l'iPhone refuse encore.
    async fn reprendre_coredevice(&self, chef: &Chef) {
        let lancee = self.video_lancee.lock().unwrap().clone();
        if lancee.as_deref() != Some("captures") {
            return;
        }
        if let Ok((200, _)) = http::appel_session_code(self.port(), &self.jeton, "/video", &json!({"mode": "coredevice"}), Duration::from_secs(60)).await {
            *self.video_lancee.lock().unwrap() = Some("coredevice".into());
            self.sans_flux_coredevice.store(false, std::sync::atomic::Ordering::Relaxed);
            chef.noter(&self.nom(), "flux CoreDevice revenu", "vidéo basculée à chaud : captures → coredevice");
        }
    }

    /// Version majeure d'iOS relevée par USB (mesures), si on la connaît.
    fn ios_majeur(&self) -> Option<u32> {
        self.mesures.lock().unwrap().get("ios")?.as_str()?.split('.').next()?.trim().parse().ok()
    }

    /// Moteur de la session : voir moteur_pour.
    pub(crate) fn moteur(&self, chef: &Chef) -> Moteur {
        moteur_pour(self.config.get("moteur").and_then(|m| m.as_str()), chef.moteur.as_deref(), &self.video_effective(chef))
    }

    /// Port du tunnel go-ios partagé que la session Python attend (dernier « --tunnel-port » de ses arguments,
    /// sinon IOS_TUNNEL_PORT, qu'elle reçoit aussi) ; None pour une session Rust ou une session sans tunnel partagé.
    pub(crate) fn port_tunnel(&self, chef: &Chef) -> Option<u16> {
        if self.moteur(chef) != Moteur::Python {
            return None;
        }
        let a = self.arguments(chef);
        let port = match a.iter().rposition(|x| x == "--tunnel-port") {
            Some(i) => a.get(i + 1).and_then(|p| p.parse::<u16>().ok()),
            None => std::env::var("IOS_TUNNEL_PORT").ok().and_then(|p| p.trim().parse::<u16>().ok()),
        };
        port.filter(|p| *p > 0)
    }

    /// Port où la session écoute (celui de ferme.json, ou un autre libre s'il était pris au lancement).
    pub fn port(&self) -> u16 {
        self.port_actuel.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Avant chaque lancement : le port voulu s'il est libre (on laisse 2 s à une session qui s'arrête de le
    /// rendre), sinon le premier libre au-dessus, hors des ports des autres iPhones et de la ferme. Rendu :
    /// le message à noter quand le port change.
    async fn choisir_port(&self, chef: &Chef) -> Option<String> {
        let libre = |p: u16| {
            ["0.0.0.0", "127.0.0.1", chef.ecoute_sessions.as_str()]
                .iter()
                .all(|a| std::net::TcpListener::bind((*a, p)).is_ok())
        };
        let mut voulu_libre = libre(self.port_voulu);
        for _ in 0..10 {
            if voulu_libre {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            voulu_libre = libre(self.port_voulu);
        }
        // tenu par une session ios-scrcpy qui connaît notre jeton (la nôtre, restée en vie) : on ne s'en écarte pas
        let a_nous = !voulu_libre
            && http::appel_session(self.port_voulu, &self.jeton, "/sante", None, Duration::from_secs(2)).await.is_ok();
        let _choix = chef.choix_port.lock().unwrap();
        let avant = self.port();
        let port = if voulu_libre || a_nous {
            self.port_voulu
        } else {
            let pris: std::collections::HashSet<u16> = chef
                .telephones
                .lock()
                .unwrap()
                .iter()
                .filter(|t| t.cle != self.cle)
                .flat_map(|t| [t.port_voulu, t.port()])
                .chain([chef.reglages.port_api])
                .collect();
            match (self.port_voulu.saturating_add(1)..u16::MAX).find(|p| !pris.contains(p) && libre(*p)) {
                Some(p) => p,
                None => self.port_voulu,
            }
        };
        self.port_actuel.store(port, std::sync::atomic::Ordering::Relaxed);
        if port != self.port_voulu {
            Some(format!("port {} déjà pris par un autre programme : session sur le port {port}", self.port_voulu))
        } else if avant != port {
            Some(format!("port {port} de nouveau libre : session dessus"))
        } else {
            None
        }
    }

    /// Arguments de la session ios-scrcpy (après le script) : options de la ferme, puis celles du téléphone,
    /// puis le mode vidéo.
    fn arguments(&self, chef: &Chef) -> Vec<String> {
        // calculé avant : video_defaut reprend le verrou des options
        let video = self.video_effective(chef);
        let mut a: Vec<String> = ["-u", &self.udid, "--sans-fenetre", "--ecoute", &chef.ecoute_sessions].map(str::to_owned).into();
        // --jeton=… collé : un jeton qui commence par « - » serait pris pour une option
        a.extend(["--port".to_owned(), self.port().to_string(), format!("--jeton={}", self.jeton)]);
        a.extend(chef.options.lock().unwrap().iter().cloned());
        a.extend(self.options.iter().cloned());
        // le dernier --video l'emporte : le choix fait pour ce téléphone passe devant celui de la ferme
        // toujours un --video : sans lui, ios-scrcpy prend son propre défaut (QuickTime sur Mac) et l'app affichait WDA
        a.extend(["--video".to_owned(), video]);
        a
    }

    fn lancer(&self, chef: &Chef) -> Result<Child> {
        if std::fs::metadata(&self.journal).map(|m| m.len() > 4_000_000).unwrap_or(false) {
            let _ = std::fs::rename(&self.journal, self.journal.with_extension("log.1"));
        }
        use std::io::Write;
        let mut sortie = std::fs::OpenOptions::new().create(true).append(true).open(&self.journal)?;
        let relances = self.etat.lock().unwrap().relances;
        writeln!(sortie, "\n===== {} démarrage (relance {relances}) =====", maintenant_texte())?;
        // Session Rust pour les modes qu'elle sait faire (MODES_RUST), sinon le script Python (V1).
        let mut commande = match self.moteur(chef) {
            Moteur::Rust => {
                writeln!(sortie, "session Rust (scx session)")?;
                let mut c = tokio::process::Command::new(&chef.programme_rust);
                c.arg("session");
                c
            }
            Moteur::Python => {
                if let Some(manque) = chef.python_manquant() {
                    writeln!(sortie, "{manque}")?;
                    anyhow::bail!(
                        "{manque} : le mode vidéo « {} » passe par la session Python (V1) ; installe-la ou choisis {}",
                        self.video_effective(chef),
                        MODES_RUST.join(", ")
                    );
                }
                writeln!(sortie, "session Python (ios_scrcpy.py)")?;
                let mut c = tokio::process::Command::new(&chef.reglages.python);
                c.arg(&chef.reglages.script);
                c
            }
        };
        *self.video_lancee.lock().unwrap() = Some(self.video_effective(chef));
        commande
            .args(self.arguments(chef))
            .stdout(sortie.try_clone()?)
            .stderr(sortie);
        // Unix, groupe à part : la relance à froid tue tout ce que la session a lancé (redirections, runwda…).
        processus::a_part(&mut commande);
        let code = chef.code(self.config.get("fichier_code").and_then(|f| f.as_str()));
        if !code.is_empty() {
            commande.env("IPHONE_CODE", code);
        }
        // le fichier aussi : un code enregistré après le lancement est lu quand la session en a besoin
        if let Some(f) = self.config.get("fichier_code").and_then(|f| f.as_str()).map(chemin_maison).or_else(|| chef.fichier_code.clone()) {
            commande.env("IPHONE_CODE_FICHIER", f);
        }
        // le WDA que la ferme signe : sans lui, la session prenait d'abord ~/.config/ios-scrcpy/wda.ipa, parfois un
        // ancien où l'iPhone qu'on vient de signer n'est pas (2026-12-15). --ipa-wda passe toujours devant.
        commande.env("IOS_SCRCPY_WDA_IPA", &chef.reglages.ipa_wda);
        if chef.https.is_some() {
            commande.env("SCX_HOTE_PUBLIC", &chef.hote_public);
        }
        // la session y relit « wda_maj_auto » à chaque lancement de WDA
        commande.env("SCX_FERME_CONFIG", std::fs::canonicalize(&chef.reglages.config).unwrap_or_else(|_| chef.reglages.config.clone()));
        let enfant = commande.spawn().context("session ios-scrcpy pas lancée")?;
        let mut e = self.etat.lock().unwrap();
        e.lance_a = Instant::now();
        e.pid = enfant.id();
        Ok(enfant)
    }

    /// Pourquoi la session s'est arrêtée : tuée par un signal, sinon sa dernière ligne qui dit quelque chose.
    fn derniere_ligne(&self, statut: Option<std::process::ExitStatus>) -> String {
        #[cfg(unix)]
        if let Some(signal) = statut.and_then(|s| std::os::unix::process::ExitStatusExt::signal(&s)) {
            return format!("tuée (signal {signal})");
        }
        let code = statut.and_then(|s| s.code()).map_or("?".into(), |c| c.to_string());
        let Ok(contenu) = std::fs::read(&self.journal) else { return format!("code {code}") };
        let fin = String::from_utf8_lossy(&contenu[contenu.len().saturating_sub(4000)..]).into_owned();
        // ce démarrage-ci seulement : le « Caused by: » d'un essai précédent passait devant l'erreur du jour
        let fin = fin.rsplit_once("\n===== ").map_or(fin.as_str(), |(_, f)| f);
        // erreur anyhow d'une session Rust : « Error: … » puis « Caused by: » et les causes en retrait → la dernière
        // cause (la plus précise) suit le message principal
        let lignes: Vec<&str> = fin.lines().map(str::trim_end).collect();
        if let Some(i) = lignes.iter().rposition(|l| *l == "Caused by:") {
            let cause = lignes[i + 1..].iter().take_while(|l| l.starts_with(' ')).map(|l| l.trim()).filter(|l| !l.is_empty()).last();
            let principal = lignes[..i].iter().rev().find(|l| l.starts_with("Error: ")).map(|l| l.trim_start_matches("Error: "));
            if let Some(cause) = cause {
                let cause = cause.split_once(": ").filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit())).map_or(cause, |(_, r)| r);
                let mut texte = match principal {
                    Some(p) => format!("{p} : {cause}"),
                    None => cause.to_owned(),
                };
                if let Some(i) = texte.find("jeton") {
                    texte.truncate(i);
                    texte.push_str("jeton …");
                }
                return texte.chars().take(400).collect();
            }
        }
        let derniere = fin
            .lines()
            .map(str::trim_end)
            .filter(|l| {
                !l.trim().is_empty()
                    && !l.starts_with(' ')
                    && !["http", "Ouvert au réseau", "iPhone :", "====="].iter().any(|p| l.starts_with(p))
            })
            .last();
        match derniere {
            Some(l) => {
                let mut ligne = l.to_owned();
                if let Some(i) = ligne.find("jeton") {
                    ligne.truncate(i);
                    ligne.push_str("jeton …");
                }
                ligne.chars().take(200).collect()
            }
            None => format!("code {code}"),
        }
    }

    async fn tuer(&self, enfant: &mut Child, poli: bool) {
        // poli : arrêt demandé à la session (elle ferme WDA, verrouille si demandé), le groupe ensuite.
        let delai = if poli { ARRET_MAX } else { Duration::from_secs(2) };
        processus::arreter(enfant, !poli, delai).await;
        self.etat.lock().unwrap().pid = None;
    }

    /// Note un échec et fixe l'attente avant la prochaine tentative.
    fn echec(&self, chef: &Chef, cause: &str) {
        let attente = self.etat.lock().unwrap().compter_echec(cause, Instant::now());
        let suite = if attente > 0 { format!("nouvel essai dans {attente} s") } else { "nouvel essai tout de suite".into() };
        chef.noter(&self.nom(), cause, &suite);
    }

    async fn boucle(self: Arc<Self>, chef: Arc<Chef>) {
        while !chef.arrete() {
            if !chef.telephones.lock().unwrap().iter().any(|x| Arc::ptr_eq(x, &self)) {
                return; // retiré de la ferme
            }
            if !self.voulu() {
                // « Débrancher proprement » puis débranché : rebranché, il repart sans clic
                let branche = chef.branche(&self.cle);
                let reprendre = {
                    let mut e = self.etat.lock().unwrap();
                    match branche {
                        Some(false) => { e.parti_ferme = true; false }
                        Some(true) if e.parti_ferme => { e.parti_ferme = false; true }
                        _ => false,
                    }
                };
                if reprendre && !self.config.get("desactive").and_then(|v| v.as_bool()).unwrap_or(false) {
                    chef.noter(&self.nom(), "rebranché", "démarrage de la session");
                    self.ouvrir();
                    continue;
                }
                self.regler("fermé", "");
                self.pause(Duration::from_secs(5)).await;
                continue;
            }
            if chef.branche(&self.cle) == Some(false) {
                // débranché ou redémarré (mise à jour d'iOS…) : CoreDevice sera réessayé à son retour
                self.sans_flux_coredevice.store(false, std::sync::atomic::Ordering::Relaxed);
                let absent = *self.etat.lock().unwrap().absent_depuis.get_or_insert_with(Instant::now);
                if self.en_wifi_seul() {
                    self.regler("débranché", "sans câble, mais sur le même Wi-Fi : tu peux le piloter quand même");
                } else if absent.elapsed() >= GRACE_USB || !self.vu_usb.load(std::sync::atomic::Ordering::Relaxed) {
                    self.regler("débranché", "absent de l'USB : s'il vient de redémarrer, déverrouille-le une fois avec le code (iOS coupe l'USB avant) ; sinon rebranche-le (câble, hub)");
                } else if self.etat.lock().unwrap().etat != "débranché" {
                    self.regler("recherche", "pas vu sur l'USB, on attend quelques secondes");
                }
                self.pause(Duration::from_millis(500)).await;
                continue;
            }
            self.etat.lock().unwrap().revenu_usb();
            // seulement vu pour de vrai (au démarrage, la liste USB n'est pas encore lue : None)
            if chef.branche(&self.cle) == Some(true) {
                self.vu_usb.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            // En attente d'Apple, l'iPhone tourne quand même : sans WDA signé, video_effective prend CoreDevice ou
            // des captures.
            let (attente, panne) = {
                let e = self.etat.lock().unwrap();
                (e.attendre_jusqua.map(|a| a.saturating_duration_since(Instant::now())), e.panne.clone())
            };
            if let Some(reste) = attente.filter(|r| !r.is_zero()) {
                self.regler("en panne", format!("{panne} · nouvel essai dans {} s", reste.as_secs_f64().round()));
                self.pause(reste.min(Duration::from_secs(2))).await;
                continue;
            }
            self.demarrer_puis_surveiller(&chef).await;
        }
    }

    /// « Se fier » demandé tout de suite par la ferme, et attendu : la session repart dès que c'est accepté. Arrêté si
    /// l'iPhone est débranché ou fermé.
    async fn demander_confiance(&self, chef: &Chef) {
        let demande = async {
            let iphone = scx_device::lister().await.ok()?.into_iter().find(|i| cle_de(&i.udid) == self.cle)?;
            iphone.jumeler(|m| self.regler("recherche", m)).await.ok()
        };
        let fini = async {
            while self.voulu() && !chef.arrete() && chef.branche(&self.cle) != Some(false) {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        };
        tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(120), demande) => {
                // accepté : on repart ; refusé ou sans réponse : 2 s avant de redemander
                let pause = if matches!(r, Ok(Some(()))) { 200 } else { 2000 };
                self.pause(Duration::from_millis(pause)).await;
            }
            _ = fini => {}
        }
    }

    async fn demarrer_puis_surveiller(&self, chef: &Chef) {
        use std::sync::atomic::Ordering::SeqCst;
        let prioritaire = self.prioritaire.swap(false, SeqCst);
        let relance = self.etat.lock().unwrap().echecs > 0;
        if prioritaire {
            // Une relance après panne qui démarre en ce moment abandonne : la demande de la personne passe.
            chef.prioritaires.fetch_add(1, SeqCst);
            for autre in chef.telephones.lock().unwrap().iter().filter(|_| chef.places.available_permits() == 0) {
                if autre.cle != self.cle && autre.en_relance.load(SeqCst) {
                    autre.ceder.store(true, SeqCst);
                }
            }
        } else if relance {
            while chef.places.available_permits() == 0 && chef.prioritaires.load(SeqCst) > 0 && self.voulu() && !chef.arrete() {
                self.regler("en panne", "laisse passer un démarrage demandé");
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
        self.regler("en file", "attend son tour");
        chef.en_file.lock().unwrap().push(self.nom());
        let place = loop {
            tokio::select! {
                garde = chef.places.acquire() => break garde.ok(),
                _ = self.reveil.notified() => {
                    if !self.voulu() || chef.arrete() { break None; }
                }
            }
        };
        chef.en_file.lock().unwrap().retain(|n| n != &self.nom());
        if prioritaire {
            chef.prioritaires.fetch_sub(1, SeqCst);
        }
        let Some(place) = place else { return };
        self.en_relance.store(relance, SeqCst);
        self.ceder.store(false, SeqCst);
        let liberee = *chef.liberee.lock().unwrap();
        if let Some(liberee) = liberee.filter(|_| !prioritaire && chef.ensemble == 1) {
            let reste = (liberee + chef.ecart).saturating_duration_since(Instant::now());
            tokio::time::sleep(reste).await;
        }
        // port choisi avant d'annoncer le démarrage : l'état « démarrage » a toujours un pid juste après
        if let Some(m) = self.choisir_port(chef).await {
            chef.noter(&self.nom(), &m, "");
        }
        if let Some(ecart) = chef.https
            && let Err(e) = https::servir(self.port_voulu + ecart, self.port()).await
        {
            chef.noter(&self.nom(), &format!("adresse https pas ouverte : {e:#}"), "");
        }
        self.regler("démarrage", "");
        // Session Python avec un tunnel go-ios partagé (--tunnel-port) : il doit répondre avant le lancement.
        if let Some(port) = self.port_tunnel(chef)
            && let Err(e) = tunnel::assurer(chef, port).await
        {
            *chef.liberee.lock().unwrap() = Some(Instant::now());
            drop(place);
            self.echec(chef, &format!("{e:#}"));
            return;
        }
        let mut enfant = match self.lancer(chef) {
            Ok(e) => e,
            Err(e) => {
                *chef.liberee.lock().unwrap() = Some(Instant::now());
                drop(place);
                self.echec(chef, &format!("{e:#}"));
                return;
            }
        };
        let mut debut = Instant::now();
        let mut pret = false;
        let mut place = Some(place);
        while debut.elapsed() < PRET_MAX && self.voulu() && !chef.arrete() && !self.ceder.load(SeqCst) {
            if enfant.try_wait().ok().flatten().is_some() {
                break;
            }
            if self.sante().await.is_some_and(|s| s.get("etat").and_then(|e| e.as_str()) == Some("ok")) {
                pret = true;
                break;
            }
            let (n, texte) = self.etape_demarrage();
            if texte == DEVERROUILLE_LE {
                // il attend une personne : ni le temps de démarrage ni la place d'un autre ne comptent
                debut = Instant::now();
                place = None;
                self.regler("recherche", texte);
            } else {
                if self.etat.lock().unwrap().etat != "démarrage" {
                    self.regler("démarrage", "");
                }
                let mut e = self.etat.lock().unwrap();
                e.etape = n;
                e.message = texte.into();
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }
        *chef.liberee.lock().unwrap() = Some(Instant::now());
        drop(place);
        self.en_relance.store(false, SeqCst);
        if !pret && self.ceder.swap(false, SeqCst) {
            self.tuer(&mut enfant, false).await;
            self.regler("en panne", "a laissé passer un démarrage demandé");
            return;
        }
        if !self.voulu() || chef.arrete() {
            self.regler("arrêt", "");
            self.tuer(&mut enfant, true).await;
            chef.noter(&self.nom(), "fermé à la demande", "");
            return;
        }
        if !pret {
            let statut = enfant.try_wait().ok().flatten();
            let cause = match statut {
                None => format!("pas prête après {} s", PRET_MAX.as_secs()),
                Some(_) => format!("arrêtée au démarrage : {}", self.derniere_ligne(statut)),
            };
            self.tuer(&mut enfant, false).await;
            // CoreDevice sans flux sur cet iPhone : pas une panne, on repart tout de suite sans lui
            if cause.contains("pas de flux vidéo CoreDevice") && !self.sans_flux_coredevice.swap(true, std::sync::atomic::Ordering::Relaxed) {
                chef.noter(&self.nom(), "pas de flux CoreDevice sur cet iPhone", &format!("session relancée en {}", self.video_effective(chef)));
                return;
            }
            // empreinte enregistrée : iOS veut un vrai doigt à chaque lancement de WDA. CoreDevice s'en passe ; noté dans
            // ferme.json, sinon l'invite reviendrait à chaque redémarrage de la ferme.
            if cause.contains("Touch ID demandé") && !self.sans_flux_coredevice.load(SeqCst) && self.video_effective(chef) == "wda" {
                if let Err(e) = chef.ecrire_video(self, "coredevice").await {
                    chef.noter(&self.nom(), &format!("vidéo CoreDevice pas notée dans ferme.json : {e:#}"), "");
                }
                *self.video.lock().unwrap() = Some("coredevice".into());
                chef.noter(&self.nom(), "iOS demande Touch ID pour WDA", "session relancée en CoreDevice, sans WDA");
                return;
            }
            // pas encore appairé avec ce serveur (« Se fier » pas touché, ou touché à l'instant) : pas une panne,
            // on réessaie toutes les 3 s au lieu de reculer jusqu'à une minute
            if pas_appaire(&cause) {
                self.regler("recherche", "touche « Se fier » sur l'iPhone (déverrouille-le d'abord), puis tape le code");
                self.demander_confiance(chef).await;
                return;
            }
            // iOS attend le code : pas une panne non plus, jamais une minute d'attente pour un iPhone déjà déverrouillé
            if attend_le_code(&cause) {
                self.regler("recherche", DEVERROUILLE_LE);
                self.pause(Duration::from_secs(1)).await;
                return;
            }
            self.echec(chef, &cause);
            return;
        }
        self.regler("prêt", "");
        if self.etat.lock().unwrap().echecs > 0 {
            chef.noter(&self.nom(), "repartie", &format!("prête en {} s", debut.elapsed().as_secs()));
        } else {
            chef.noter(&self.nom(), "prêt", &format!("en {} s", debut.elapsed().as_secs()));
        }
        chef.finir_arrivee(self);
        if chef.verrouiller_au_repos {
            {
                let mut e = self.etat.lock().unwrap();
                e.dernier_usage = Instant::now();
                e.a_verrouiller = true;
            }
            // Reverrouillé tout de suite seulement si on l'a ouvert nous-mêmes : code tapé pour lancer WDA, ou ferme
            // arrêtée qui l'avait ouvert pour la reprise. Déjà ouvert pour une autre raison : au repos, comme les autres.
            let code = self.sante().await.and_then(|s| s.get("code_au_depart").and_then(|v| v.as_bool())).unwrap_or(false);
            if code || chef.reprise_prendre(&self.cle) {
                self.verrouiller().await;
            }
        } else if chef.deverrouiller {
            let _ = self.bouton("deverrouiller", 10).await;
        }
        self.surveiller(chef, &mut enfant).await;
    }

    async fn surveiller(&self, chef: &Chef, enfant: &mut Child) {
        let mut mauvais_depuis: Option<Instant> = None;
        let mut stable = false;
        let mut essai_coredevice = Instant::now();
        loop {
            self.pause(Duration::from_secs(3)).await;
            if !self.voulu() || chef.arrete() {
                self.regler("arrêt", "");
                self.tuer(enfant, true).await;
                chef.noter(&self.nom(), if chef.arrete() { "ferme arrêtée" } else { "fermé à la demande" }, "");
                return;
            }
            if let Some(statut) = enfant.try_wait().ok().flatten() {
                self.etat.lock().unwrap().pid = None;
                let cause = format!("session arrêtée : {}", self.derniere_ligne(Some(statut)));
                self.echec(chef, &cause);
                return;
            }
            if chef.branche(&self.cle) == Some(false) {
                // débranché ou redémarré (mise à jour d'iOS…) : CoreDevice sera réessayé à son retour
                self.sans_flux_coredevice.store(false, std::sync::atomic::Ordering::Relaxed);
                let absent = *self.etat.lock().unwrap().absent_depuis.get_or_insert_with(Instant::now);
                // dit tout de suite (l'app l'affiche), sans attendre que la session se taise
                self.regler("débranché", "plus sur l'USB : rebranche-le, ou déverrouille-le avec le code s'il redémarre ; il repart seul");
                // session sans câble rendue exprès : arrêt poli, l'iPhone répond encore
                let rendu = self.en_wifi_seul();
                if rendu || absent.elapsed() >= GRACE_USB {
                    self.tuer(enfant, rendu).await;
                    chef.noter(&self.nom(), if rendu { "session sans câble fermée" } else { "débranché" }, "session arrêtée, reprise au retour");
                    return;
                }
                continue;
            }
            // revenu après une absence (changement de port…) : ses liaisons USB sont mortes, la session repart
            // tout de suite au lieu d'attendre 45 s de silence
            if self.etat.lock().unwrap().absent_depuis.take().is_some() {
                self.tuer(enfant, false).await;
                chef.noter(&self.nom(), "rebranché", "session relancée");
                return;
            }
            let s = self.sante().await;
            if let Some(s) = s.as_ref().filter(|s| s.get("etat").and_then(|e| e.as_str()) == Some("ok")) {
                mauvais_depuis = None;
                self.regler("prêt", "");
                if chef.verrouiller_au_repos {
                    self.suivre_usage(chef, s).await;
                }
                if essai_coredevice.elapsed() >= REESSAI_COREDEVICE && self.flux_a_reessayer() {
                    essai_coredevice = Instant::now();
                    self.reprendre_coredevice(chef).await;
                }
                // iOS mis à jour (26 → 27…) ou iPhone signé depuis le lancement : le bon mode n'est plus celui
                // de la session, on la relance dans le bon
                let lancee = self.video_lancee.lock().unwrap().clone();
                let voulue = self.video_effective(chef);
                if lancee.is_some_and(|l| l != voulue) && self.etat.lock().unwrap().lance_a.elapsed() >= Duration::from_secs(30) {
                    chef.noter(&self.nom(), "mode vidéo à changer", &format!("session relancée en {voulue}"));
                    self.tuer(enfant, false).await;
                    return;
                }
                let lance_a = self.etat.lock().unwrap().lance_a;
                if !stable && lance_a.elapsed() >= STABLE {
                    stable = true;
                    let mut e = self.etat.lock().unwrap();
                    e.echecs = 0;
                    e.niveau_clignote = 0;
                    e.rapides.clear();
                }
                continue;
            }
            let debut_panne = *mauvais_depuis.get_or_insert_with(Instant::now);
            let raison = match &s {
                Some(s) => s
                    .get("raisons")
                    .and_then(|r| r.as_array())
                    .map(|r| r.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("; "))
                    .unwrap_or_default(),
                None => "session injoignable".into(),
            };
            self.regler("prêt", format!("attention : {raison}"));
            if debut_panne.elapsed() >= MUET_MAX {
                self.tuer(enfant, false).await;
                self.echec(chef, &format!("{raison} depuis {} s", MUET_MAX.as_secs()));
                return;
            }
        }
    }
}

/// iPhone en iOS 27 tombé en captures : le flux CoreDevice est redemandé à ce rythme.
const REESSAI_COREDEVICE: Duration = Duration::from_secs(20);

/// Utilisé à la main : pas de verrouillage au repos avant ce temps sans toucher l'écran.
const MAIN: Duration = Duration::from_secs(300);
/// Un contact sur l'écran aussi près du lancement de la session : la personne branche l'iPhone, elle ne s'en sert pas.
const BRANCHEMENT: Duration = Duration::from_secs(120);
/// Écran éteint ce temps après le dernier toucher d'un iPhone qu'on vient de brancher.
const REPOS_BRANCHE: Duration = Duration::from_secs(15);

/// Essais de verrouillage au repos avant d'abandonner jusqu'au prochain usage (écran qui ne s'éteint jamais).
const VERROUS_RATES_MAX: u32 = 5;

/// Dans la sortie de `ps -A -o pid=,pgid=,args=` : les sessions lancées avec le jeton d'un de nos iPhones (son nom,
/// pid, groupe). Ni la ferme elle-même, ni les gardiens de WDA (`scx wda-garde`, sans jeton).
#[cfg_attr(windows, allow(dead_code))]
pub(crate) fn sessions_orphelines(ps: &str, jetons: &[(String, String)], moi: u32) -> Vec<(String, i32, i32)> {
    let mut restes = Vec::new();
    for ligne in ps.lines() {
        let mut champs = ligne.split_whitespace();
        let (Some(pid), Some(pgid)) = (champs.next().and_then(|p| p.parse::<i32>().ok()), champs.next().and_then(|p| p.parse::<i32>().ok()))
        else {
            continue;
        };
        let args: Vec<&str> = champs.collect();
        if pid as u32 == moi || args.contains(&"wda-garde") {
            continue;
        }
        if let Some((nom, _)) = jetons.iter().find(|(_, j)| !j.is_empty() && args.iter().any(|a| a.strip_prefix("--jeton=") == Some(j.as_str()))) {
            restes.push((nom.clone(), pid, pgid));
        }
    }
    restes
}

/// Python ou ios_scrcpy.py absents : la phrase à montrer, sinon None.
fn python_manquant(reglages: &Reglages) -> Option<String> {
    [("python", &reglages.python), ("ios_scrcpy.py", &reglages.script)]
        .into_iter()
        .find(|(_, chemin)| !chemin.is_file())
        .map(|(quoi, chemin)| format!("{quoi} introuvable : {}", chemin.display()))
}

/// Avant de démarrer : Python et ios_scrcpy.py ne sont exigés que si des iPhones de ferme.json passent par la
/// session Python (moteur « python » ou mode vidéo hors de MODES_RUST). Refusé seulement si tous en ont besoin
/// (la ferme ne servirait à rien) ; sinon un avertissement, et ces iPhones-là disent pourquoi ils ne démarrent pas.
/// Un ferme.json illisible n'est pas jugé ici : Chef::nouveau le dit.
pub fn verifier(reglages: &Reglages) -> Result<()> {
    let Some(config) = std::fs::read(&reglages.config).ok().and_then(|o| serde_json::from_slice::<Value>(&o).ok()) else {
        return Ok(());
    };
    let besoins = besoins_python(&config);
    let Some(manque) = (!besoins.is_empty()).then(|| python_manquant(reglages)).flatten() else {
        return Ok(());
    };
    let total = config.get("telephones").and_then(|t| t.as_array()).map_or(0, |t| t.len());
    let qui = besoins.join(", ");
    if besoins.len() == total {
        return Err(anyhow!("{manque} (session Python demandée par : {qui} ; moteur « python » ou mode vidéo hors de {})", MODES_RUST.join(", ")));
    }
    eprintln!("attention : {manque} : session Python impossible pour {qui} ; les autres iPhones passent par la session Rust");
    Ok(())
}

pub use chemin_maison as chemin;

/// iOS refuse tout sur l'USB tant qu'une personne n'a pas tapé le code (scx-session, `MESSAGE_BFU` et rouvrir.rs).
pub(crate) fn attend_le_code(cause: &str) -> bool {
    cause.contains("déverrouille-le une fois à la main")
}

/// L'iPhone n'est pas (encore) appairé avec ce serveur : usbmuxd n'a pas son dossier d'appairage.
pub(crate) fn pas_appaire(cause: &str) -> bool {
    let c = cause.to_lowercase();
    c.contains("pairrecorddata") || c.contains("pair record") || c.contains("invalidhostid")
}

/// Le service USB qui ne répond pas un instant n'apprend rien : la dernière liste connue reste. Oubliée, la ferme
/// lançait tous ses iPhones, même débranchés (17 à la fois, 2026-12-20).
pub(crate) fn retenir_liste(connue: &mut Option<HashSet<String>>, vue: Option<HashSet<String>>) {
    if vue.is_some() {
        *connue = vue;
    }
}

/// Le Wi-Fi de la config tel que l'API le montre : nom, et si un mot de passe est gardé (jamais lui). Null sans Wi-Fi.
pub(crate) fn wifi_public(w: Option<&Value>) -> Value {
    match w.and_then(|w| w.get("nom")).and_then(|n| n.as_str()).filter(|n| !n.is_empty()) {
        Some(nom) => {
            let w = w.unwrap();
            let proxys: serde_json::Map<String, Value> = w.get("proxys").and_then(|p| p.as_object()).map(|p| p.iter().map(|(k, v)| (k.clone(), proxy_public(v))).collect()).unwrap_or_default();
            json!({
                "nom": nom,
                "mdp": w.get("mdp").and_then(|m| m.as_str()).is_some_and(|m| !m.is_empty()),
                "proxy": w.get("proxy").map(proxy_public).unwrap_or(Value::Null),
                "proxys": proxys,
            })
        }
        None => Value::Null,
    }
}

/// Un proxy pour l'app : tout sauf le mot de passe (seulement s'il y en a un)
fn proxy_public(p: &Value) -> Value {
    let mut o = p.as_object().cloned().unwrap_or_default();
    let a_mdp = o.remove("mdp").and_then(|m| m.as_str().map(|m| !m.is_empty())).unwrap_or(false);
    if o.contains_key("hote") {
        o.insert("mdp".into(), json!(a_mdp));
    }
    Value::Object(o)
}

fn proxy_lisible(p: &Value) -> String {
    if p.is_null() {
        return "celui du serveur (ou aucun)".into();
    }
    if p.get("aucun").and_then(|a| a.as_bool()) == Some(true) {
        return "aucun".into();
    }
    if let Some(pac) = p.get("pac").and_then(|x| x.as_str()).filter(|x| !x.is_empty()) {
        return pac.to_owned();
    }
    format!("{}:{}", p["hote"].as_str().unwrap_or(""), p["port"].as_u64().unwrap_or(0))
}

/// null (retiré), {"aucun": true}, {"pac": "http(s)://…"} ou {"hote", "port", "utilisateur"?, "mdp"?}
fn proxy_valide(p: &Value) -> std::result::Result<(), String> {
    if p.is_null() || p.get("aucun").and_then(|a| a.as_bool()) == Some(true) {
        return Ok(());
    }
    let t = |k: &str| p.get(k).and_then(|x| x.as_str()).unwrap_or("");
    if !t("pac").is_empty() {
        let pac = t("pac");
        return if (pac.starts_with("http://") || pac.starts_with("https://")) && pac.len() <= 2000 && !pac.contains(char::is_whitespace) {
            Ok(())
        } else {
            Err("adresse PAC : http(s)://…, sans espace".into())
        };
    }
    let hote = t("hote");
    if hote.is_empty() || hote.len() > 253 || hote.contains(char::is_whitespace) || hote.contains("://") {
        return Err("proxy : hôte sans espace ni « http:// » (ex. 10.0.0.2 ou proxy.exemple.fr)".into());
    }
    if !(1..=65535).contains(&p.get("port").and_then(|x| x.as_u64()).unwrap_or(0)) {
        return Err("proxy : port de 1 à 65535".into());
    }
    if t("utilisateur").len() > 128 || t("mdp").len() > 256 {
        return Err("proxy : identifiant ou mot de passe trop long".into());
    }
    Ok(())
}

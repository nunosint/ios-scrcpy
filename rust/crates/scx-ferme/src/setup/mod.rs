//! Setup des iPhones : réglages, mise à jour d'iOS, apps et écran d'accueil, joués par la ferme et suivis en direct
//! dans l'app.
//!
//! - Un seul iPhone à la fois, et un seul ouvert : reverrouillé (retour de redémarrage compris) avant de passer au
//!   suivant. Plusieurs iPhones ouverts côte à côte font sortir Apple Pay.
//! - Rien n'est téléchargé en 4G : mise à jour et apps attendent que l'iPhone soit sur le Wi-Fi.
//! - Aucun mot de passe Apple ici : quand l'iPhone le demande, l'étape passe « à toi » et reprend seule ensuite.
//! - Ce qui est fait est noté (setup-etat.json) : relancer ne refait que le reste.

mod accueil;
mod ecran;
mod moteur;
mod recette;

use crate::{Chef, Telephone, cle_de, http};
use accueil::{EcranAccueil, Grille};
use anyhow::{Context, Result, anyhow, bail};
use ecran::Ecran;
use moteur::{Appareil, Blocage, Dit, Moteur};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub use ecran::{LECTURE, lire_capture};

/// Un réglage proposé dans l'app ; son nom est celui de sa recette.
struct Reglage {
    cle: &'static str,
    groupe: &'static str,
    /// Coché tant que la personne n'a rien choisi
    defaut: bool,
    /// À faire en dernier (menu d'AssistiveTouch, compte Apple connecté, écran d'accueil)
    fin: bool,
    note: &'static str,
}

const fn r(cle: &'static str, groupe: &'static str, defaut: bool, note: &'static str) -> Reglage {
    Reglage { cle, groupe, defaut, fin: false, note }
}
const fn fin(cle: &'static str, groupe: &'static str, defaut: bool, note: &'static str) -> Reglage {
    Reglage { cle, groupe, defaut, fin: true, note }
}

const SANS_SIM: &str = "Sauté sans carte SIM";
const PAR_ASSISTIVE: &str = "Passe par le bouton AssistiveTouch";
const TOUCH_ID: &str = "iPhone à bouton seulement";

const REGLAGES: &[Reglage] = &[
    r("batterie", "Affichage", true, ""),
    r("police_petite", "Affichage", true, ""),
    r("true_tone_coupe", "Affichage", true, ""),
    r("verrouillage_auto_jamais", "Affichage", true, "La ferme reverrouille l'iPhone elle-même"),
    r("en_veille_coupe", "Affichage", true, "iPhone sans bouton seulement"),
    r("apparence_clair", "Affichage", false, ""),
    r("apparence_sombre", "Affichage", false, ""),
    r("toucher", "Affichage", true, ""),
    r("assistivetouch_coupe", "Affichage", false, "Empêche les réglages qui passent par ce bouton"),
    r("nom_ferme", "Système", false, ""),
    r("maj_ios_coupees", "Système", true, ""),
    r("maj_apps_coupees", "Système", true, ""),
    r("accessoires_toujours", "Système", false, ""),
    r("airdrop_coupe", "Réseau", true, ""),
    r("bluetooth_coupe", "Réseau", true, ""),
    r("wifi_auto_coupe", "Réseau", false, "Sur le Wi-Fi choisi plus haut"),
    r("suivi_coupe", "Sécurité", true, ""),
    r("touch_id_coupe", "Sécurité", true, TOUCH_ID),
    r("touch_id_supprime", "Sécurité", false, "iPhone à bouton seulement. Définitif : il faudra reposer le doigt"),
    r("face_id_app_store_coupe", "Sécurité", true, "iPhone à Face ID seulement"),
    fin("rotation", "Affichage", true, PAR_ASSISTIVE),
    fin("mode_lune", "Système", true, PAR_ASSISTIVE),
    fin("cellulaire_faibles_donnees", "Réseau", true, SANS_SIM),
    fin("cellulaire_icloud_coupe", "Réseau", true, SANS_SIM),
    fin("cellulaire_arriere_plan_wifi", "Réseau", true, ""),
    fin("widgets_gauche_retires", "Affichage", true, ""),
];

/// Une mise à jour d'iOS (téléchargement, installation, redémarrage) dépasse rarement 30 min
const MAJ_MAX: Duration = Duration::from_secs(90 * 60);
const PRET_MAX: Duration = Duration::from_secs(150);
/// L'iPhone reste ouvert tant que le setup lit son écran
const GARDE: Duration = Duration::from_secs(240);

fn maintenant() -> i64 {
    chrono::Utc::now().timestamp()
}

#[derive(Clone)]
struct Etape {
    cle: String,
    nom: String,
    /// attend, en_cours, a_toi, fait, deja, saute, echec
    etat: &'static str,
    detail: String,
    debut: i64,
    fin: i64,
    /// Une capture montre où elle a bloqué
    image: bool,
}

#[derive(Clone)]
struct Tel {
    cle: String,
    udid: String,
    nom: String,
    /// attend, en_cours, a_toi, fini, echec, arrete
    etat: &'static str,
    message: String,
    etapes: Vec<Etape>,
}

impl Tel {
    fn resume(&self) -> Value {
        let compte = |l: &[&str]| self.etapes.iter().filter(|e| l.contains(&e.etat)).count();
        let en_cours = self.etapes.iter().find(|e| matches!(e.etat, "en_cours" | "a_toi"));
        json!({
            "udid": self.udid, "nom": self.nom, "etat": self.etat, "message": self.message,
            "total": self.etapes.len(), "faits": compte(&["fait", "deja", "saute"]), "echecs": compte(&["echec"]),
            "etape": en_cours.map(|e| &e.nom), "detail": en_cours.map(|e| &e.detail), "etape_debut": en_cours.map(|e| e.debut),
        })
    }

    fn json(&self) -> Value {
        let mut v = self.resume();
        v["etapes"] = self
            .etapes
            .iter()
            .map(|e| json!({"cle": e.cle, "nom": e.nom, "etat": e.etat, "detail": e.detail, "debut": e.debut, "fin": e.fin, "image": e.image}))
            .collect();
        v
    }
}

#[derive(Default)]
struct Course {
    en_cours: bool,
    /// « Arrêter » demandé : l'iPhone en cours est reverrouillé, puis plus rien
    arret: bool,
    debut: i64,
    fin: i64,
    erreur: String,
    tels: Vec<Tel>,
}

/// Ce que la personne a demandé pour ce lancement.
struct Choix {
    reglages: Vec<&'static Reglage>,
    apps: bool,
    maj: bool,
    ecran: bool,
    refaire: bool,
}

pub struct Setup {
    dossier: PathBuf,
    modele: Mutex<Value>,
    /// iPhone (clé) → étape → quand
    faits: Mutex<HashMap<String, Map<String, Value>>>,
    course: Mutex<Course>,
    passer: Notify,
}

fn lire_json(f: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(f).ok()?).ok()
}

fn ecrire_json(f: &Path, v: &Value) -> Result<()> {
    let provisoire = f.with_extension("json.nouveau");
    std::fs::write(&provisoire, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&provisoire, f).with_context(|| format!("{} pas écrit", f.display()))
}

/// Le modèle, remis d'équerre : réglages connus, apps complètes, écran d'accueil lisible.
fn modele_propre(v: &Value) -> Result<Value> {
    let apps: Vec<Value> = v["apps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| Some(json!({"nom": a["nom"].as_str()?, "id": a["id"].as_u64()?, "bundle": a["bundle"].as_str().filter(|b| !b.is_empty())?})))
        .collect();
    let reglages: Vec<&str> = match v["reglages"].as_array() {
        Some(l) => REGLAGES.iter().map(|r| r.cle).filter(|c| l.iter().any(|x| x == c)).collect(),
        None => REGLAGES.iter().filter(|r| r.defaut).map(|r| r.cle).collect(),
    };
    if reglages.contains(&"apparence_clair") && reglages.contains(&"apparence_sombre") {
        bail!("apparence claire et sombre : choisis l'une des deux");
    }
    if reglages.contains(&"toucher") && reglages.contains(&"assistivetouch_coupe") {
        bail!("AssistiveTouch activé et coupé : choisis l'un des deux");
    }
    let ecran = if v["ecran"].is_null() { Value::Null } else { EcranAccueil::lire(&v["ecran"])?.json() };
    Ok(json!({
        "reglages": reglages,
        "apps": apps,
        "wifi": v["wifi"].as_str().unwrap_or_default().trim(),
        "ecran": ecran,
        "au_choix": groupes(v),
    }))
}

/// Groupes d'apps dont l'iPhone n'a qu'une : celle qui est déjà là est gardée, l'autre n'est pas installée.
fn groupes(modele: &Value) -> Vec<Vec<String>> {
    serde_json::from_value(modele["au_choix"].clone()).unwrap_or_default()
}

impl Setup {
    pub fn nouveau(dossier_ferme: &Path) -> Setup {
        let modele = lire_json(&dossier_ferme.join("setup.json")).unwrap_or(Value::Null);
        let faits = lire_json(&dossier_ferme.join("setup-etat.json")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
        Setup {
            dossier: dossier_ferme.to_owned(),
            modele: Mutex::new(modele_propre(&modele).or_else(|_| modele_propre(&Value::Null)).expect("modèle par défaut")),
            faits: Mutex::new(faits),
            course: Mutex::default(),
            passer: Notify::new(),
        }
    }

    /// Pour /api/ferme, relu chaque seconde ou deux par l'app : l'essentiel, sans les étapes.
    pub fn resume(&self) -> Value {
        let c = self.course.lock().unwrap();
        json!({
            "disponible": LECTURE, "maintenant": maintenant(), "en_cours": c.en_cours, "arret": c.arret, "debut": c.debut, "fin": c.fin, "erreur": c.erreur,
            "tels": c.tels.iter().map(Tel::resume).collect::<Vec<_>>(),
        })
    }

    fn complet(&self) -> Value {
        let mut v = self.resume();
        v["tels"] = self.course.lock().unwrap().tels.iter().map(Tel::json).collect();
        v["modele"] = self.modele.lock().unwrap().clone();
        v["catalogue"] = REGLAGES
            .iter()
            .map(|r| json!({"cle": r.cle, "groupe": r.groupe, "note": r.note, "nom": recette::charger(r.cle).map(|x| x.nom).unwrap_or_default()}))
            .collect();
        v["faits"] = json!(*self.faits.lock().unwrap());
        v
    }

    fn poser_modele(&self, v: &Value) -> Result<Value> {
        let propre = modele_propre(v)?;
        ecrire_json(&self.dossier.join("setup.json"), &propre)?;
        *self.modele.lock().unwrap() = propre.clone();
        Ok(propre)
    }

    fn fait(&self, tel: &str, etape: &str) -> Option<String> {
        self.faits.lock().unwrap().get(tel)?.get(etape)?.as_str().map(str::to_owned)
    }

    fn noter_fait(&self, tel: &str, etape: &str) {
        let v = {
            let mut f = self.faits.lock().unwrap();
            f.entry(tel.to_owned()).or_default().insert(etape.to_owned(), json!(crate::maintenant_texte()));
            json!(*f)
        };
        let _ = ecrire_json(&self.dossier.join("setup-etat.json"), &v);
    }

    fn sur_tel(&self, cle: &str, f: impl FnOnce(&mut Tel)) {
        if let Some(t) = self.course.lock().unwrap().tels.iter_mut().find(|t| t.cle == cle) {
            f(t);
        }
    }

    fn sur_etape(&self, tel: &str, etape: &str, f: impl FnOnce(&mut Etape)) {
        self.sur_tel(tel, |t| {
            if let Some(e) = t.etapes.iter_mut().find(|e| e.cle == etape) {
                f(e);
            }
        });
    }

    fn image(&self, tel: &str, etape: &str) -> PathBuf {
        let propre = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || "_-.".contains(*c)).collect::<String>().replace("..", "");
        self.dossier.join("setup-images").join(propre(tel)).join(format!("{}.png", propre(etape)))
    }

    fn arret_demande(&self) -> bool {
        self.course.lock().unwrap().arret
    }

    async fn attendre_arret(&self) {
        while !self.arret_demande() {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

// ------------------------------------------------------------------------------------------------------------- l'iPhone

/// L'iPhone reste verrouillé : on n'insiste pas, pour ne pas le bloquer par des codes répétés.
#[derive(Debug)]
struct ResteVerrouille(String);
impl std::fmt::Display for ResteVerrouille {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "l'iPhone reste verrouillé, je n'insiste pas : {}", self.0)
    }
}
impl std::error::Error for ResteVerrouille {}

/// Un iPhone de la ferme, piloté par sa session.
struct Pilote {
    t: Arc<Telephone>,
    refuse: AtomicBool,
    /// Ouvert par le setup, pas encore reverrouillé
    ouvert_ici: AtomicBool,
}

impl Pilote {
    fn modele(&self) -> String {
        self.mesure("modele")
    }
    fn ios(&self) -> String {
        self.mesure("ios")
    }
    fn mesure(&self, cle: &str) -> String {
        self.t.mesures.lock().unwrap()[cle].as_str().unwrap_or_default().to_owned()
    }
    fn touch_id(&self) -> bool {
        matches!(self.modele().as_str(), "iPhone12,8" | "iPhone14,6")
    }
    fn pret(&self) -> bool {
        self.t.etat.lock().unwrap().etat == "prêt"
    }

    async fn attendre_pret(&self, max: Duration) -> Result<()> {
        let fin = Instant::now() + max;
        while !self.pret() {
            if Instant::now() > fin {
                let e = self.t.etat.lock().unwrap();
                bail!("pas prêt : {}{}{}", e.etat, if e.message.is_empty() { "" } else { ", " }, e.message);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Ok(())
    }

    async fn poster(&self, chemin: &str, corps: Value, delai: u64) -> Result<Value> {
        self.attendre_pret(Duration::from_secs(60)).await?; // l'USB a pu clignoter
        let (code, v) = http::appel_session_code(self.t.port(), &self.t.jeton, chemin, &corps, Duration::from_secs(delai)).await?;
        if code != 200 {
            bail!("{}", v["erreur"].as_str().map_or_else(|| format!("{chemin} : HTTP {code}"), str::to_owned));
        }
        Ok(v)
    }

    async fn outil(&self, corps: Value, delai: u64) -> Result<Value> {
        self.poster("/outil", corps, delai).await
    }

    async fn ouvert(&self) -> Result<bool> {
        // les deux : la ferme dit parfois « ouvert » un SE resté verrouillé, et un écran qui s'allume se lit mal
        Ok(self.t.etat.lock().unwrap().deverrouille && !self.lire().await?.verrouille())
    }

    /// Retour à l'accueil puis écran éteint, vérifié. Trois essais.
    async fn reposer(&self) -> bool {
        self.t.etat.lock().unwrap().garder_jusqua = None;
        if !self.ouvert_ici.load(Ordering::Relaxed) && !self.t.etat.lock().unwrap().deverrouille {
            return true;
        }
        // parti de l'USB encore ouvert (sans verrouillage automatique, il le reste) : on attend son retour
        if self.attendre_pret(Duration::from_secs(90)).await.is_err() {
            return false;
        }
        let _ = self.accueil().await;
        for essai in 0..3 {
            if essai > 0 {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            if self.t.verrouiller().await {
                self.ouvert_ici.store(false, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    async fn usb(&self) -> Result<scx_device::Iphone> {
        let liste = tokio::time::timeout(Duration::from_secs(5), scx_device::lister()).await.map_err(|_| anyhow!("liste USB sans réponse"))??;
        liste.into_iter().find(|i| cle_de(&i.udid) == self.t.cle).ok_or_else(|| anyhow!("l'iPhone n'est pas sur l'USB"))
    }

    async fn sur_wifi(&self) -> Result<bool> {
        let i = self.usb().await?;
        tokio::time::timeout(Duration::from_secs(8), i.sur_wifi())
            .await
            .ok()
            .flatten()
            .context("impossible de savoir si l'iPhone est sur le Wi-Fi : rien n'est téléchargé")
    }

    async fn icones(&self) -> Result<plist::Value> {
        let i = self.usb().await?;
        let xml = tokio::time::timeout(Duration::from_secs(20), i.icones()).await.map_err(|_| anyhow!("écran d'accueil : pas de réponse"))??;
        Ok(plist::Value::from_reader_xml(xml.as_bytes())?)
    }

    async fn poser_icones(&self, v: &plist::Value) -> Result<()> {
        let mut xml = Vec::new();
        v.to_writer_xml(&mut xml)?;
        let i = self.usb().await?;
        tokio::time::timeout(Duration::from_secs(20), i.ranger_icones(&String::from_utf8(xml)?)).await.map_err(|_| anyhow!("écran d'accueil : pas de réponse"))?
    }
}

impl Appareil for Pilote {
    async fn lire(&self) -> Result<Ecran> {
        let mut essai = 0;
        loop {
            essai += 1;
            self.attendre_pret(Duration::from_secs(60)).await?;
            {
                let mut e = self.t.etat.lock().unwrap();
                if e.garder_jusqua.is_some() {
                    e.garder_jusqua = Some(Instant::now() + GARDE);
                }
            }
            let lu = async {
                match http::appel_session_brut(self.t.port(), &self.t.jeton, "/capture.png", Duration::from_secs(15)).await? {
                    (200, _, png) => tokio::task::spawn_blocking(move || lire_capture(png)).await?,
                    (code, ..) => Err(anyhow!("capture d'écran : HTTP {code}")),
                }
            };
            match lu.await {
                Err(e) if essai >= 3 => return Err(e),
                Err(_) => tokio::time::sleep(Duration::from_secs(1)).await,
                ok => return ok,
            }
        }
    }

    async fn toucher(&self, x: f64, y: f64) -> Result<()> {
        self.poster("/geste", json!({"points": [[x, y]], "duree": 60}), 20).await.map(drop)
    }

    async fn glisser(&self, de: (f64, f64), a: (f64, f64), ms: u64) -> Result<()> {
        self.poster("/geste", json!({"points": [[de.0, de.1], [a.0, a.1]], "duree": ms}), 20).await.map(drop)
    }

    async fn porter(&self, (x1, y1): (f64, f64), (x2, y2): (f64, f64)) -> Result<()> {
        // à part : arrêté au milieu, le geste va quand même au bout (jamais de doigt laissé posé)
        let (port, jeton) = (self.t.port(), self.t.jeton.clone());
        let geste = tokio::spawn(async move {
            let doigt = async |op: &str, x: f64, y: f64| {
                http::appel_session_code(port, &jeton, "/hid", &json!({"ordres": [{"op": op, "x": x, "y": y}]}), Duration::from_secs(10)).await
            };
            let suite = async {
                doigt("d", x1, y1).await?;
                tokio::time::sleep(Duration::from_millis(500)).await;
                for k in 1..=25 {
                    let p = f64::from(k) / 25.0;
                    doigt("m", x1 + (x2 - x1) * p, y1 + (y2 - y1) * p).await?;
                    tokio::time::sleep(Duration::from_millis(35)).await;
                }
                tokio::time::sleep(Duration::from_millis(800)).await;
                Ok::<_, anyhow::Error>(())
            };
            let r = suite.await;
            let leve = doigt("u", x2, y2).await;
            r.and(leve.map(drop))
        });
        geste.await??;
        tokio::time::sleep(Duration::from_secs(1)).await;
        Ok(())
    }

    async fn taper(&self, texte: &str) -> Result<()> {
        let r = self.outil(json!({"op": "texte", "texte": texte}), 60).await?;
        if r["ignores"].as_u64().unwrap_or(0) > 0 {
            bail!("un caractère de ce texte n'existe pas au clavier");
        }
        Ok(())
    }

    async fn code(&self) -> Result<()> {
        self.outil(json!({"op": "code"}), 30).await.map(drop)
    }

    async fn ouvrir(&self, url: &str, app: Option<&str>) -> Result<()> {
        let mut c = json!({"op": "ouvrir_url", "url": url});
        if let Some(a) = app {
            c["bundle"] = json!(a);
        }
        self.outil(c, 40).await.map(drop)
    }

    async fn fermer(&self, bundle: &str) -> Result<()> {
        self.outil(json!({"op": "fermer_app", "bundle": bundle}), 40).await.map(drop)
    }

    async fn accueil(&self) -> Result<()> {
        self.poster("/bouton", json!({"nom": "accueil"}), 20).await.map(drop)
    }

    async fn apps(&self) -> Result<HashSet<String>> {
        let v = self.outil(json!({"op": "apps"}), 40).await?;
        Ok(v["apps"].as_array().into_iter().flatten().filter_map(|a| a[0].as_str().map(str::to_owned)).collect())
    }

    async fn assurer_ouvert(&self) -> Result<()> {
        if self.refuse.load(Ordering::Relaxed) {
            return Err(ResteVerrouille("ouverture déjà refusée".into()).into());
        }
        self.attendre_pret(Duration::from_secs(60)).await?;
        let garder = |t: &Telephone| t.etat.lock().unwrap().garder_jusqua = Some(Instant::now() + GARDE);
        if self.ouvert().await? {
            garder(&self.t);
            return Ok(());
        }
        self.ouvert_ici.store(true, Ordering::Relaxed);
        let mut raison = self.t.deverrouiller(true).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        if !self.ouvert().await? && self.lire().await?.pave() {
            // le pavé attend : le code une fois de plus au même endroit, et c'est tout (la session refuse de le
            // retaper dans les 10 s)
            tokio::time::sleep(Duration::from_secs(9)).await;
            match self.code().await {
                Ok(()) => raison = self.t.deverrouiller(true).await,
                Err(e) => raison = Some(format!("{e:#}")),
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        if !self.ouvert().await? {
            self.refuse.store(true, Ordering::Relaxed);
            return Err(ResteVerrouille(raison.unwrap_or_else(|| "déverrouille-le une fois à la main".into())).into());
        }
        garder(&self.t);
        Ok(())
    }
}

// ------------------------------------------------------------------------------------------------------------- le setup

enum Issue {
    Fait(String),
    Deja(String),
    Saute(String),
}

fn etape(cle: impl Into<String>, nom: impl Into<String>) -> Etape {
    Etape { cle: cle.into(), nom: nom.into(), etat: "attend", detail: String::new(), debut: 0, fin: 0, image: false }
}

/// Les étapes d'un iPhone, dans l'ordre : iOS d'abord (l'assistant d'après mise à jour remet des réglages), puis les
/// réglages, les apps, les réglages de fin et l'écran d'accueil.
fn plan(c: &Choix, modele: &Value) -> Vec<Etape> {
    let reglages = |fin: bool| {
        c.reglages.iter().filter(move |r| r.fin == fin).map(|r| etape(format!("reglage.{}", r.cle), recette::charger(r.cle).map(|x| x.nom).unwrap_or_default()))
    };
    let mut l = Vec::new();
    if c.maj {
        l.push(etape("maj_ios", "Mise à jour d'iOS"));
    }
    l.extend(reglages(false));
    if c.apps {
        l.extend(modele["apps"].as_array().into_iter().flatten().map(|a| etape(format!("app.{}", a["bundle"].as_str().unwrap_or_default()), a["nom"].as_str().unwrap_or_default())));
    }
    l.extend(reglages(true));
    if c.ecran && !modele["ecran"].is_null() {
        l.push(etape("ecran", "Écran d'accueil"));
    }
    l
}

struct Travail {
    chef: Arc<Chef>,
    p: Pilote,
    choix: Arc<Choix>,
    modele: Value,
    /// pas de carte SIM (page Cellulaire vide)
    sans_sim: AtomicBool,
}

impl Travail {
    fn setup(&self) -> &Setup {
        &self.chef.setup
    }

    async fn jouer(&self, etape: &str, recette: &str, plus: &[(&str, &str)]) -> Result<()> {
        let mut variables: HashMap<String, String> = plus.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect();
        variables.insert("nom_ferme".into(), self.p.t.nom());
        if let Some(w) = self.modele["wifi"].as_str().filter(|w| !w.is_empty()) {
            variables.insert("wifi".into(), w.into());
        }
        let r = recette::charger(recette)?;
        self.avec_moteur(etape, variables, async |m| m.jouer(&r).await).await
    }

    async fn avec_moteur<R>(&self, etape: &str, variables: HashMap<String, String>, f: impl AsyncFnOnce(&Moteur<'_, Pilote>) -> Result<R>) -> Result<R> {
        let (s, cle) = (self.setup(), self.p.t.cle.as_str());
        let dire = |d: Dit| {
            let (etat, texte) = match d {
                Dit::Fait(t) => ("en_cours", t.to_owned()),
                Dit::AToi(t) => ("a_toi", t.to_owned()),
                Dit::Repris => ("en_cours", "reprise".to_owned()),
            };
            s.sur_tel(cle, |t| {
                t.etat = etat;
                if let Some(e) = t.etapes.iter_mut().find(|e| e.cle == etape) {
                    (e.etat, e.detail) = (etat, texte);
                }
            });
        };
        f(&Moteur { a: &self.p, variables, dire: &dire, rythme: 1.0 }).await
    }

    fn detail(&self, etape: &str, texte: &str) {
        self.setup().sur_etape(&self.p.t.cle, etape, |e| e.detail = texte.to_owned());
    }

    /// Jamais de téléchargement en 4G : sur le Wi-Fi, ou erreur.
    async fn assurer_wifi(&self, etape: &str) -> Result<()> {
        if self.p.sur_wifi().await? {
            return Ok(());
        }
        let Some(nom) = self.modele["wifi"].as_str().filter(|w| !w.is_empty()) else {
            bail!("l'iPhone n'est pas sur le Wi-Fi, et aucun Wi-Fi n'est choisi : rien n'est téléchargé en 4G");
        };
        self.detail(etape, &format!("rejoint le Wi-Fi {nom}"));
        self.jouer(etape, "wifi_rejoindre", &[]).await?;
        for _ in 0..5 {
            if self.p.sur_wifi().await? {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        bail!("l'iPhone n'a pas rejoint le Wi-Fi {nom} : rien n'est téléchargé en 4G")
    }

    async fn faire(&self, e: &Etape) -> Result<Issue> {
        if let Some(cle) = e.cle.strip_prefix("reglage.") {
            return self.reglage(e, cle).await;
        }
        if let Some(bundle) = e.cle.strip_prefix("app.") {
            return self.app(e, bundle).await;
        }
        match e.cle.as_str() {
            "maj_ios" => self.maj_ios().await,
            "ecran" => self.ecran().await,
            c => bail!("étape inconnue : {c}"),
        }
    }

    async fn reglage(&self, e: &Etape, cle: &str) -> Result<Issue> {
        let saute = |t: &str| Ok(Issue::Saute(t.into()));
        match cle {
            "touch_id_coupe" | "touch_id_supprime" if !self.p.touch_id() => return saute("iPhone à Face ID"),
            "face_id_app_store_coupe" if self.p.touch_id() => return saute("iPhone à bouton"),
            "en_veille_coupe" if self.p.touch_id() => return saute("n'existe pas sur cet iPhone"),
            _ => {}
        }
        if !self.choix.refaire
            && let Some(quand) = self.setup().fait(&self.p.t.cle, &e.cle)
        {
            return Ok(Issue::Deja(quand));
        }
        let sim = matches!(cle, "cellulaire_faibles_donnees" | "cellulaire_icloud_coupe");
        if sim && self.sans_sim.load(Ordering::Relaxed) {
            return saute("pas de carte SIM");
        }
        // iOS 18 : page différente, recette à part quand il y en a une
        let ancien = format!("{cle}_ios18");
        let recette = if self.p.t.ios_majeur().is_some_and(|v| v < 26) && recette::existe(&ancien) { &ancien } else { cle };
        let mut r = self.jouer(&e.cle, recette, &[]).await;
        if r.as_ref().is_err_and(|e| !e.is::<ResteVerrouille>()) {
            if sim && self.p.lire().await?.montre("~Pas de SIM|~No SIM|~Activer le forfait cellulaire|~Set Up Cellular") {
                self.sans_sim.store(true, Ordering::Relaxed);
                return saute("pas de carte SIM");
            }
            // un appui perdu suffit à rater un réglage ; chaque recette repart de zéro, un second essai est sans risque
            self.detail(&e.cle, "deuxième essai");
            r = self.jouer(&e.cle, recette, &[]).await;
        }
        r?;
        Ok(Issue::Fait(String::new()))
    }

    async fn app(&self, e: &Etape, bundle: &str) -> Result<Issue> {
        let la = self.p.apps().await?;
        // l'iPhone fait foi, pas ce qui est noté : une app supprimée est réinstallée
        if la.contains(bundle) {
            return Ok(Issue::Deja("installée".into()));
        }
        let choix = groupes(&self.modele);
        if choix.iter().any(|g| g.iter().any(|b| b == bundle) && g.iter().any(|b| la.contains(b))) {
            return Ok(Issue::Saute("l'iPhone a déjà l'autre au choix".into()));
        }
        let app = self.modele["apps"].as_array().into_iter().flatten().find(|a| a["bundle"] == bundle).context("app absente du modèle")?;
        self.p.assurer_ouvert().await?;
        self.assurer_wifi(&e.cle).await?;
        self.jouer(&e.cle, "app_store", &[("id_app", &app["id"].to_string()), ("bundle", bundle)]).await?;
        Ok(Issue::Fait("installée".into()))
    }

    async fn maj_ios(&self) -> Result<Issue> {
        let (e, avant) = ("maj_ios", self.p.ios());
        self.p.assurer_ouvert().await?;
        self.assurer_wifi(e).await?;
        self.jouer(e, "maj_ios", &[]).await?;
        if self.p.lire().await?.montre("~est à jour|~is up to date") {
            return Ok(Issue::Deja(format!("iOS {avant}, le plus récent")));
        }
        if !self.p.reposer().await {
            bail!("mise à jour lancée, mais l'iPhone ne se verrouille pas");
        }
        self.chef.noter(&self.p.t.nom(), "setup : mise à jour d'iOS lancée, il va redémarrer tout seul", "");
        let (debut, mut parti) = (Instant::now(), false);
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let minutes = debut.elapsed().as_secs() / 60;
            let pret = self.p.pret();
            parti |= !pret;
            let ios = self.p.ios();
            if pret && !ios.is_empty() && ios != avant {
                break;
            }
            self.detail(e, &if pret { format!("télécharge et prépare ({minutes} min), écran éteint") } else { format!("redémarre et installe ({minutes} min)") });
            if debut.elapsed() > MAJ_MAX {
                bail!("toujours en iOS {avant} après {minutes} min{}", if parti { "" } else { " : regarde Réglages › Mise à jour logicielle" });
            }
        }
        // tout juste revenu, sa session finit de se mettre en place ; puis l'assistant d'iOS est passé
        self.detail(e, "revenu, passe l'assistant d'iOS");
        tokio::time::sleep(Duration::from_secs(20)).await;
        self.p.attendre_pret(PRET_MAX).await?;
        let suite = if self.jouer(e, "apres_maj", &[]).await.is_ok() { "" } else { " ; l'assistant d'iOS est peut-être encore à l'écran" };
        // l'assistant remet les mises à jour automatiques et d'autres réglages
        if let Some(f) = self.setup().faits.lock().unwrap().get_mut(&self.p.t.cle) {
            f.retain(|k, _| k != "reglage.maj_ios_coupees");
        }
        Ok(Issue::Fait(format!("iOS {avant} → {}{suite}", self.p.ios())))
    }

    /// Range puis relit l'iPhone pour vérifier l'ordre.
    async fn ecran(&self) -> Result<Issue> {
        let mut e = EcranAccueil::lire(&self.modele["ecran"])?;
        e.choisir(&groupes(&self.modele), &self.p.apps().await?);
        let grille = Grille::de(&self.p.modele());
        self.p.assurer_ouvert().await?;
        self.avec_moteur("ecran", HashMap::new(), async |m| {
            // deux passes : iOS remet à l'écran des apps qui n'étaient que dans la bibliothèque, la 2e les cite toutes
            for passe in 0..2 {
                let (icones, absentes) = e.ranger(&self.p.icones().await?);
                let voulu = EcranAccueil::depuis(&icones);
                (m.dire)(Dit::Fait("range les icônes"));
                self.p.poser_icones(&icones).await?;
                for _ in 0..4 {
                    m.attendre(1.5).await;
                    let lu = EcranAccueil::depuis(&self.p.icones().await?);
                    if lu.dock != voulu.dock || lu.pages != voulu.pages {
                        continue;
                    }
                    if let Some(g) = grille
                        && let Err(err) = accueil::placer(m, g, &e, &absentes).await
                    {
                        // une icône mal posée (dossier créé) : la 2e passe remet tout à plat et recommence
                        if passe == 0 && err.to_string().contains("devrait être") {
                            break;
                        }
                        return Err(err);
                    }
                    let mut t = String::new();
                    if grille.is_none() && e.pages.iter().flatten().any(|c| *c == accueil::Case::Vide) {
                        t = "dans l'ordre, sans les cases vides (modèle pas mesuré)".into();
                    }
                    if !absentes.is_empty() {
                        t += &format!("{}absentes : {}", if t.is_empty() { "" } else { " ; " }, absentes.join(", "));
                    }
                    return Ok(Issue::Fait(t));
                }
            }
            bail!("l'iPhone n'a pas gardé l'ordre demandé")
        })
        .await
    }

    /// Toutes les étapes de cet iPhone. Err : inutile de continuer avec lui.
    async fn derouler(&self) -> Result<()> {
        let (s, cle) = (self.setup(), self.p.t.cle.clone());
        let etapes: Vec<Etape> = s.course.lock().unwrap().tels.iter().find(|t| t.cle == cle).map(|t| t.etapes.clone()).unwrap_or_default();
        let mut apps_ratees = 0;
        for e in etapes {
            if e.cle.starts_with("app.") && apps_ratees >= 2 {
                s.sur_etape(&cle, &e.cle, |x| (x.etat, x.detail) = ("saute", "deux échecs de suite".into()));
                continue;
            }
            s.sur_etape(&cle, &e.cle, |x| (x.etat, x.debut) = ("en_cours", maintenant()));
            let r = tokio::select! {
                r = self.faire(&e) => r,
                _ = s.passer.notified() => Err(anyhow!("passée à ta demande")),
            };
            let (etat, detail, image, arret) = match r {
                Ok(Issue::Fait(t)) => {
                    s.noter_fait(&cle, &e.cle);
                    ("fait", t, false, None)
                }
                Ok(Issue::Deja(t)) => ("deja", t, false, None),
                Ok(Issue::Saute(t)) => ("saute", t, false, None),
                Err(err) => {
                    let png = err.downcast_ref::<Blocage>().map(|b| b.png.as_slice()).filter(|p| !p.is_empty());
                    let image = png.is_some_and(|p| {
                        let f = s.image(&cle, &e.cle);
                        std::fs::create_dir_all(f.parent().unwrap()).and_then(|()| std::fs::write(f, p)).is_ok()
                    });
                    self.chef.noter(&self.p.t.nom(), &format!("setup : {} pas fait", e.nom), &format!("{err:#}"));
                    ("echec", format!("{err:#}"), image, (err.is::<ResteVerrouille>() || !self.p.pret()).then_some(err))
                }
            };
            s.sur_tel(&cle, |t| t.etat = "en_cours");
            s.sur_etape(&cle, &e.cle, |x| (x.etat, x.detail, x.image, x.fin) = (etat, detail, image, maintenant()));
            if e.cle.starts_with("app.") {
                apps_ratees = if etat == "echec" { apps_ratees + 1 } else { 0 };
            }
            if let Some(err) = arret {
                return Err(err);
            }
        }
        Ok(())
    }
}

/// Les iPhones l'un après l'autre.
async fn boucle(chef: Arc<Chef>, choix: Arc<Choix>, modele: Value) {
    let s = &chef.setup;
    loop {
        if s.arret_demande() {
            break;
        }
        let attendent: Vec<String> = s.course.lock().unwrap().tels.iter().filter(|t| t.etat == "attend").map(|t| t.cle.clone()).collect();
        if attendent.is_empty() {
            break;
        }
        // un iPhone que quelqu'un regarde passe après les autres
        let tels: Vec<_> = attendent.iter().filter_map(|c| chef.trouver(c)).collect();
        if tels.is_empty() {
            break;
        }
        let debranche = |t: &Telephone| t.etat.lock().unwrap().etat == "débranché";
        let libres = || tels.iter().filter(|t| !t.etat.lock().unwrap().regardee);
        // les débranchés après les autres : le temps qu'ils reviennent
        let Some(t) = libres().find(|t| !debranche(t)).or_else(|| libres().next()).cloned() else {
            for t in &tels {
                s.sur_tel(&t.cle, |x| x.message = "quelqu'un le regarde : j'attends".into());
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(3)) => {}
                () = s.attendre_arret() => {}
            }
            continue;
        };
        s.sur_tel(&t.cle, |x| (x.etat, x.message) = ("en_cours", String::new()));
        let travail = Travail {
            chef: chef.clone(),
            p: Pilote { t: t.clone(), refuse: AtomicBool::new(false), ouvert_ici: AtomicBool::new(false) },
            choix: choix.clone(),
            modele: modele.clone(),
            sans_sim: AtomicBool::new(false),
        };
        let r = tokio::select! {
            r = async {
                if !travail.p.pret() {
                    let fin = Instant::now() + Duration::from_secs(20);
                    while debranche(&t) {
                        if Instant::now() > fin {
                            bail!("débranché de l'USB");
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    t.ouvrir();
                    travail.p.attendre_pret(PRET_MAX).await?;
                }
                travail.derouler().await
            } => r,
            () = s.attendre_arret() => Ok(()),
        };
        let repose = travail.p.reposer().await;
        let arret = s.arret_demande();
        s.sur_tel(&t.cle, |x| {
            for e in x.etapes.iter_mut().filter(|e| matches!(e.etat, "en_cours" | "a_toi")) {
                (e.etat, e.detail, e.fin) = ("attend", "arrêtée".into(), maintenant());
            }
            let rates = x.etapes.iter().filter(|e| e.etat == "echec").count();
            (x.etat, x.message) = match r {
                Err(e) => ("echec", format!("{e:#}")),
                Ok(()) if arret => ("arrete", String::new()),
                Ok(()) if rates > 0 => ("echec", format!("{rates} étape{} à revoir", if rates > 1 { "s" } else { "" })),
                Ok(()) => ("fini", String::new()),
            };
        });
        if !repose {
            // deux iPhones ouverts à côté l'un de l'autre : Apple Pay
            let m = format!("{} ne se verrouille pas : arrêté là, pour ne pas en avoir deux d'ouverts", t.nom());
            chef.noter(&t.nom(), "setup arrêté", &m);
            s.course.lock().unwrap().erreur = m;
            break;
        }
    }
    let mut c = s.course.lock().unwrap();
    for t in c.tels.iter_mut().filter(|t| t.etat == "attend") {
        t.etat = "arrete";
        t.message.clear();
    }
    (c.en_cours, c.arret, c.fin) = (false, false, maintenant());
    let (n, ok) = (c.tels.len(), c.tels.iter().filter(|t| t.etat == "fini").count());
    drop(c);
    chef.noter("ferme", &format!("setup terminé : {ok} iPhone(s) sur {n} sans échec"), "");
}

fn lancer(chef: &Arc<Chef>, corps: &Value) -> Result<()> {
    if !LECTURE {
        bail!("le setup lit l'écran des iPhones : il faut une ferme sous Windows ou macOS");
    }
    let s = &chef.setup;
    let modele = s.modele.lock().unwrap().clone();
    let oui = |cle: &str| corps[cle].as_bool().unwrap_or(false);
    let choix = Choix {
        reglages: if oui("reglages") { REGLAGES.iter().filter(|r| modele["reglages"].as_array().is_some_and(|l| l.iter().any(|x| x == r.cle))).collect() } else { vec![] },
        apps: oui("apps"),
        maj: oui("maj"),
        ecran: oui("ecran"),
        refaire: oui("refaire"),
    };
    let etapes = plan(&choix, &modele);
    if etapes.is_empty() {
        bail!("rien à faire : coche au moins une chose");
    }
    let mut tels: Vec<Tel> = Vec::new();
    for t in corps["tels"].as_array().into_iter().flatten().filter_map(|u| chef.trouver(u.as_str()?)) {
        if !tels.iter().any(|x| x.cle == t.cle) {
            tels.push(Tel { cle: t.cle.clone(), udid: t.udid.clone(), nom: t.nom(), etat: "attend", message: String::new(), etapes: etapes.clone() });
        }
    }
    if tels.is_empty() {
        bail!("choisis au moins un iPhone");
    }
    let n = tels.len();
    {
        let mut c = s.course.lock().unwrap();
        if c.en_cours {
            bail!("un setup est déjà en cours");
        }
        *c = Course { en_cours: true, debut: maintenant(), tels, ..Default::default() };
    }
    chef.noter("ferme", &format!("setup lancé depuis l'app : {n} iPhone(s), {} étape(s) chacun", etapes.len()), "");
    tokio::spawn(boucle(chef.clone(), Arc::new(choix), modele));
    Ok(())
}

/// Le modèle d'après un iPhone déjà prêt : ses apps de l'App Store et son écran d'accueil.
async fn copier(chef: &Arc<Chef>, tel: &str) -> Result<Value> {
    let p = Pilote { t: chef.trouver(tel).context("téléphone inconnu")?, refuse: AtomicBool::new(false), ouvert_ici: AtomicBool::new(false) };
    let (apps, icones) = tokio::join!(p.apps(), p.icones());
    let apps = scx_apple::magasin::par_bundles(&apps?.into_iter().collect::<Vec<_>>()).await?;
    let mut m = chef.setup.modele.lock().unwrap().clone();
    m["apps"] = json!(apps);
    m["ecran"] = EcranAccueil::depuis(&icones?).json();
    chef.setup.poser_modele(&m)
}

/// Donne son proxy à l'app du tunnel (None : le retire) et répond à iOS : ouvre l'iPhone, touche « Autoriser », fait
/// taper le code par la session, puis le reverrouille.
pub(crate) async fn regler_tunnel(chef: &Arc<Chef>, t: &Arc<Telephone>, jeton: &str, proxy: Option<&Value>, installer: Option<&std::path::Path>) -> Result<()> {
    if chef.setup.course.lock().unwrap().tels.iter().any(|x| x.cle == t.cle && x.etat == "en_cours") {
        bail!("un setup est en cours sur cet iPhone");
    }
    let p = Pilote { t: t.clone(), refuse: AtomicBool::new(false), ouvert_ici: AtomicBool::new(false) };
    let r = async {
        p.assurer_ouvert().await?;
        if let Some(ipa) = installer {
            // iPhone ouvert d'abord : verrouillé, iOS peut refuser une nouvelle app
            p.usb().await?.installer_tunnel(ipa, |_| ()).await?;
        }
        p.usb().await?.regler_tunnel(jeton, proxy).await?;
        let recette = recette::charger(if proxy.is_some() { "tunnel_autoriser" } else { "tunnel_retirer" })?;
        Moteur { a: &p, variables: HashMap::new(), dire: &|_| {}, rythme: 1.0 }.jouer(&recette).await
    }
    .await;
    p.reposer().await;
    r
}

pub async fn servir(chef: &Arc<Chef>, requete: &http::Requete, flux: &mut tokio::net::TcpStream) {
    let s = &chef.setup;
    let corps = &requete.corps;
    let tel = corps["tel"].as_str().unwrap_or_default();
    let r = match (requete.methode.as_str(), requete.chemin.as_str()) {
        ("GET", "/api/setup") => Ok(s.complet()),
        ("GET", "/api/setup_image") => {
            // tel=UDID/étape
            let (udid, etape) = requete.tel.split_once('/').unwrap_or_default();
            return match std::fs::read(s.image(&cle_de(udid), etape)) {
                Ok(png) => http::repondre_octets(flux, "image/png", &png).await,
                Err(_) => http::repondre(flux, 404, &json!({"erreur": "pas d'image"})).await,
            };
        }
        ("POST", "/api/setup_modele") => s.poser_modele(&corps["modele"]).map(|m| json!({"modele": m})),
        ("POST", "/api/setup_lancer") => lancer(chef, corps).map(|()| json!({"ok": true})),
        ("POST", "/api/setup_arreter") => {
            let mut c = s.course.lock().unwrap();
            c.arret = c.en_cours;
            Ok(json!({"ok": true}))
        }
        ("POST", "/api/setup_passer") => {
            s.passer.notify_waiters();
            Ok(json!({"ok": true}))
        }
        ("POST", "/api/setup_apps") => scx_apple::magasin::chercher(corps["terme"].as_str().unwrap_or_default()).await.map(|l| json!({"apps": l})),
        ("POST", "/api/setup_copier") => copier(chef, tel).await.map(|m| json!({"modele": m})),
        _ => return http::repondre(flux, 404, &json!({"erreur": "inconnu", "pas_a_jour": true})).await,
    };
    match r {
        Ok(v) => http::repondre(flux, 200, &v).await,
        Err(e) => http::repondre(flux, 400, &json!({"erreur": format!("{e:#}")})).await,
    }
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn catalogue_et_modele() {
        for r in REGLAGES {
            assert!(recette::existe(r.cle), "{} sans recette", r.cle);
        }
        let m = modele_propre(&Value::Null).unwrap();
        assert_eq!(m["reglages"].as_array().unwrap().len(), REGLAGES.iter().filter(|r| r.defaut).count());
        assert!(!m["reglages"].as_array().unwrap().iter().any(|r| r == "touch_id_supprime"), "jamais une suppression par défaut");
        let m = modele_propre(&json!({"reglages": ["rotation", "inconnu", "batterie"], "apps": [{"nom": "A", "id": 1, "bundle": "a"}, {"nom": "B"}], "wifi": " Maison "})).unwrap();
        assert_eq!(m["reglages"], json!(["batterie", "rotation"]));
        assert_eq!((m["apps"].as_array().unwrap().len(), &m["wifi"]), (1, &json!("Maison")));
        assert!(modele_propre(&json!({"reglages": ["apparence_clair", "apparence_sombre"]})).is_err());
    }

    #[test]
    fn ordre_des_etapes() {
        let modele = modele_propre(&json!({"reglages": ["rotation", "batterie"], "apps": [{"nom": "A", "id": 1, "bundle": "a"}], "ecran": {"dock": ["a"]}})).unwrap();
        let choix = |maj, apps, ecran| Choix { reglages: REGLAGES.iter().filter(|r| ["rotation", "batterie"].contains(&r.cle)).collect(), apps, maj, ecran, refaire: false };
        let cles = |c| plan(&c, &modele).into_iter().map(|e| e.cle).collect::<Vec<_>>();
        assert_eq!(cles(choix(true, true, true)), ["maj_ios", "reglage.batterie", "app.a", "reglage.rotation", "ecran"]);
        assert_eq!(cles(choix(false, false, false)), ["reglage.batterie", "reglage.rotation"]);
    }

    #[test]
    fn image_reste_dans_son_dossier() {
        let s = Setup::nouveau(Path::new("/f"));
        assert_eq!(s.image("A1", "app.fr.b"), Path::new("/f/setup-images/A1/app.fr.b.png"));
        assert!(!s.image("..", "../../ferme").to_string_lossy().contains(".."));
    }
}

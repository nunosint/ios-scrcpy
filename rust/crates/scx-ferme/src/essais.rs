//! Essais de la ferme, sans iPhone ni USB ni Apple : la session ios-scrcpy est remplacée par un petit script
//! shell (il note ses arguments et son code, puis attend) et par un faux serveur HTTP sur 127.0.0.1 qui répond
//! à /sante et /bouton comme une session. Tout se passe dans un dossier temporaire.

use super::*;
use std::sync::atomic::AtomicU64;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const JETON_API: &str = "jeton+essai/=";
const JETON_API_URL: &str = "jeton%2Bessai%2F%3D";

// ---------------------------------------------------------------------------------------------------------
// Banc d'essai

static COMPTEUR: AtomicU64 = AtomicU64::new(0);

/// Dossier neuf pour un essai : ferme.json, journaux, code, fausse session. Effacé à la fin s'il réussit.
struct Banc {
    dossier: PathBuf,
}

impl Banc {
    fn nouveau(nom: &str) -> Banc {
        let n = COMPTEUR.fetch_add(1, Ordering::SeqCst);
        let dossier = std::env::temp_dir().join(format!("scx-essai-{nom}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dossier);
        std::fs::create_dir_all(&dossier).unwrap();
        std::fs::write(dossier.join("code"), "135790\n").unwrap();
        let script = include_str!("../../../essais/faux-session.sh").replace("@DOSSIER@", &dossier.display().to_string());
        std::fs::write(dossier.join("faux-session.sh"), script).unwrap();
        // Faux « scx » pour le moteur rust : « faux-scx session ARGS » lance la même fausse session.
        let scx = format!("#!/bin/sh\nshift\nFAUX_MOTEUR=rust exec /bin/sh '{}' \"$@\"\n", dossier.join("faux-session.sh").display());
        std::fs::write(dossier.join("faux-scx"), scx).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dossier.join("faux-scx"), std::fs::Permissions::from_mode(0o755)).unwrap();
        Banc { dossier }
    }

    fn config(&self) -> PathBuf {
        self.dossier.join("ferme.json")
    }

    fn reglages(&self) -> Reglages {
        Reglages {
            config: self.config(),
            python: "/bin/sh".into(),
            script: self.dossier.join("faux-session.sh"),
            images: self.dossier.join("images"),
            ipa_wda: self.dossier.join("wda.ipa"),
            ecoute_api: "127.0.0.1".into(),
            port_api: 0,
            jeton_api: JETON_API.into(),
        }
    }

    /// Écrit ferme.json (journaux et code dans le dossier de l'essai, jamais ceux de la machine) et crée le chef.
    fn chef(&self, config: Value) -> Arc<Chef> {
        self.chef_avec(config, self.reglages())
    }

    fn chef_avec(&self, mut config: Value, reglages: Reglages) -> Arc<Chef> {
        let o = config.as_object_mut().unwrap();
        o.entry("journaux").or_insert(json!(self.dossier.join("journaux")));
        o.entry("fichier_code").or_insert(json!(self.dossier.join("code")));
        o.entry("scx").or_insert(json!(self.dossier.join("faux-scx")));
        std::fs::write(self.config(), serde_json::to_vec_pretty(&config).unwrap()).unwrap();
        Chef::nouveau(reglages).unwrap()
    }

    fn lire_config(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.config()).unwrap()).unwrap()
    }

    fn lire(&self, nom: &str) -> Option<String> {
        std::fs::read_to_string(self.dossier.join(nom)).ok()
    }

    /// Comportement de la fausse session d'un port : panne, panne-une-fois, muette (sinon : prête).
    fn mode(&self, port: u16, mode: &str) {
        std::fs::write(self.dossier.join(format!("mode-{port}")), mode).unwrap();
    }
}

impl Drop for Banc {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.dossier);
        }
    }
}

fn tel(chef: &Chef, i: usize) -> Arc<Telephone> {
    chef.telephones.lock().unwrap()[i].clone()
}

fn etat_de(t: &Telephone) -> (&'static str, String) {
    let e = t.etat.lock().unwrap();
    (e.etat, e.message.clone())
}

fn il_y_a(secondes: u64) -> Instant {
    Instant::now().checked_sub(Duration::from_secs(secondes)).expect("machine allumée depuis assez longtemps")
}

/// Attend qu'une condition soit vraie (20 ms entre deux coups d'œil), `max` au plus.
async fn attendre(max: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let fin = Instant::now() + max;
    while Instant::now() < fin {
        if condition() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    condition()
}

/// Arrête proprement les boucles des téléphones et leurs fausses sessions.
async fn tout_arreter(chef: &Arc<Chef>) {
    let tels: Vec<_> = chef.telephones.lock().unwrap().clone();
    for t in &tels {
        t.fermer();
    }
    let fini = attendre(Duration::from_secs(20), || tels.iter().all(|t| t.etat.lock().unwrap().pid.is_none())).await;
    chef.arret.store(true, Ordering::Relaxed);
    for t in &tels {
        t.reveil.notify_one();
    }
    assert!(fini, "des sessions tournent encore après la fermeture");
}

fn processus_vivant(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Faux serveur de session : /sante rend ce que dit `sante`, le reste {} ; chaque requête est notée
/// (« MÉTHODE chemin corps »), et le jeton reçu aussi.
struct FausseSession {
    /// /bouton répond une erreur (écran qui ne s'éteint pas)
    refuse: Arc<AtomicBool>,
    port: u16,
    requetes: Arc<Mutex<Vec<String>>>,
    jetons: Arc<Mutex<HashSet<String>>>,
}

impl FausseSession {
    fn a_recu(&self, ligne: &str) -> bool {
        self.requetes.lock().unwrap().iter().any(|r| r == ligne)
    }
    fn boutons(&self) -> Vec<String> {
        self.requetes.lock().unwrap().iter().filter(|r| r.starts_with("POST /bouton")).cloned().collect()
    }
}

async fn fausse_session(sante: impl Fn(u16) -> Value + Send + Sync + 'static) -> FausseSession {
    let ecouteur = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = ecouteur.local_addr().unwrap().port();
    let requetes = Arc::new(Mutex::new(Vec::new()));
    let jetons = Arc::new(Mutex::new(HashSet::new()));
    let (r, j, sante) = (requetes.clone(), jetons.clone(), Arc::new(sante));
    let refuse = Arc::new(AtomicBool::new(false));
    let re = refuse.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut flux, _)) = ecouteur.accept().await else { continue };
            let (r, j, sante, re) = (r.clone(), j.clone(), sante.clone(), re.clone());
            tokio::spawn(async move {
                let Ok(req) = http::lire_requete(&mut flux).await else { return };
                r.lock().unwrap().push(format!("{} {} {}", req.methode, req.chemin, req.corps));
                j.lock().unwrap().insert(req.jeton.clone());
                let corps = if req.chemin == "/sante" { sante(port) } else { json!({}) };
                let code = if req.chemin == "/bouton" && re.load(Ordering::SeqCst) { "500 Erreur" } else { "200 OK" };
                let _ = flux.write_all(format!("HTTP/1.0 {code}\r\nContent-Type: application/json\r\n\r\n{corps}").as_bytes()).await;
            });
        }
    });
    FausseSession { port, requetes, jetons, refuse }
}

/// Sert l'API de la ferme sur un port libre de 127.0.0.1.
async fn api(chef: &Arc<Chef>) -> u16 {
    let ecouteur = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = ecouteur.local_addr().unwrap().port();
    let chef = chef.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut flux, _)) = ecouteur.accept().await else { continue };
            let chef = chef.clone();
            tokio::spawn(async move { chef.servir_requete(&mut flux).await });
        }
    });
    port
}

/// Requête brute à l'API : (code, JSON). Code 0 si la connexion est coupée sans réponse.
async fn appeler(port: u16, methode: &str, cible: &str, corps: Option<&str>) -> (u16, Value) {
    let mut flux = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let donnees = corps.unwrap_or_default();
    let requete = format!("{methode} {cible} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{donnees}", donnees.len());
    flux.write_all(requete.as_bytes()).await.unwrap();
    let mut reponse = Vec::new();
    let _ = flux.read_to_end(&mut reponse).await;
    let texte = String::from_utf8_lossy(&reponse);
    let Some((tete, corps)) = texte.split_once("\r\n\r\n") else { return (0, Value::Null) };
    let code = tete.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (code, serde_json::from_str(corps).unwrap_or(Value::Null))
}

async fn poster(port: u16, chemin: &str, corps: Value) -> (u16, Value) {
    appeler(port, "POST", &format!("{chemin}?jeton={JETON_API_URL}"), Some(&corps.to_string())).await
}

/// Le mode vidéo que retiendra ios-scrcpy : comme argparse, le dernier « --video » l'emporte.
fn video_retenue(args: &[String]) -> &str {
    let i = args.iter().rposition(|a| a == "--video").expect("toujours un --video");
    &args[i + 1]
}

// ---------------------------------------------------------------------------------------------------------
// ferme.json

#[test]
fn config_valeurs_par_defaut() {
    let banc = Banc::nouveau("defauts");
    let chef = banc.chef(json!({"telephones": [
        {"udid": "00008101-000a1b2c3d4e5f60"},
        {"udid": "00008101-000B1B2C3D4E5F61", "nom": "iphone-02", "port": 9000, "jeton": "fixe", "video": "captures",
         "options": ["--port-wda", 8101]},
        {"udid": "00008120-000C1B2C3D4E5F62", "video": "inconnu"},
    ]}));
    assert!(chef.options.lock().unwrap().is_empty());
    assert_eq!(chef.video_defaut(), "coredevice", "sans WDA signé ni --video : CoreDevice (pas de compte Apple demandé)");
    assert_eq!(*chef.repos.lock().unwrap(), Duration::from_secs(60));
    assert_eq!(chef.ecart, Duration::from_secs(2));
    assert!(chef.verrouiller_au_repos);
    assert!(chef.deverrouiller);
    assert!(!chef.adopter_nouveaux && !chef.demander_accord);
    assert_eq!(chef.ecoute_sessions, "127.0.0.1");
    assert_eq!(chef.hote_public, "127.0.0.1");
    assert_eq!(chef.modele_url, "http://{hote}:{port}/?jeton={jeton}");

    let (a, b, c) = (tel(&chef, 0), tel(&chef, 1), tel(&chef, 2));
    assert_eq!(a.nom(), "00008101-000a1b2c3d4e5f60", "sans nom : l'UDID");
    assert_eq!(a.cle, "00008101000A1B2C3D4E5F60");
    assert_eq!((a.port_voulu, b.port_voulu, c.port_voulu), (8750, 9000, 8770), "8750 + 10 × rang, sauf port donné");
    assert_eq!(a.jeton.len(), 12);
    assert!(a.jeton.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    assert_eq!(b.jeton, "fixe");
    assert_eq!(b.options, ["--port-wda", "8101"], "un nombre dans les options devient du texte");
    assert_eq!(*b.video.lock().unwrap(), Some("captures".into()));
    assert_eq!(*c.video.lock().unwrap(), None, "mode vidéo inconnu ignoré");
    assert!(!a.voulu(), "rien n'est ouvert sans « ouvrir_au_demarrage »");

    // Jetons gardés (lisibles par toi seul), journaux fermés aux autres
    use std::os::unix::fs::PermissionsExt;
    let journaux = banc.dossier.join("journaux");
    assert_eq!(std::fs::metadata(&journaux).unwrap().permissions().mode() & 0o777, 0o700);
    let jetons = journaux.join("jetons.json");
    assert_eq!(std::fs::metadata(&jetons).unwrap().permissions().mode() & 0o777, 0o600);
    let gardes: HashMap<String, String> = serde_json::from_slice(&std::fs::read(&jetons).unwrap()).unwrap();
    assert_eq!(gardes.get(&a.udid), Some(&a.jeton));
}

#[test]
fn config_jetons_gardes_d_un_demarrage_a_l_autre() {
    let banc = Banc::nouveau("jetons");
    let config = json!({"telephones": [{"udid": "AAAA"}, {"udid": "BBBB"}]});
    let premier = banc.chef(config.clone());
    let (a, b) = (tel(&premier, 0).jeton.clone(), tel(&premier, 1).jeton.clone());
    assert_ne!(a, b);
    let second = banc.chef(config);
    assert_eq!(tel(&second, 0).jeton, a, "la page d'un iPhone garde son adresse après un redémarrage de la ferme");
    assert_eq!(tel(&second, 1).jeton, b);
}

#[test]
fn config_reglages_donnes() {
    let banc = Banc::nouveau("reglages");
    let chef = banc.chef(json!({
        "options": ["--video", "quicktime", "--h264"], "repos": 0, "ecart": 0.5, "verrouiller_au_repos": false,
        "deverrouiller": false, "ecoute": "0.0.0.0", "hote": "ferme.local", "url": "https://{hote}/{nom}?j={jeton}",
        "video": "coredevice", "ignorer": ["0000-abc", "DEF"], "adopter_nouveaux": "demander", "ouvrir_au_demarrage": true,
        "telephones": [{"udid": "A"}, {"udid": "B", "desactive": true}],
    }));
    assert_eq!(*chef.repos.lock().unwrap(), Duration::ZERO);
    assert_eq!(chef.ecart, Duration::from_millis(500));
    assert!(!chef.verrouiller_au_repos && !chef.deverrouiller);
    assert_eq!((chef.ecoute_sessions.as_str(), chef.hote_public.as_str()), ("0.0.0.0", "ferme.local"));
    assert_eq!(chef.video_defaut(), "coredevice", "« video » de ferme.json passe devant --video des options");
    assert_eq!(*chef.ignorer.lock().unwrap(), HashSet::from(["0000ABC".to_owned(), "DEF".to_owned()]));
    assert!(chef.adopter_nouveaux && !chef.demander_accord, "« demander » : adopté sans accord");
    assert!(tel(&chef, 0).voulu(), "ouvert au démarrage");
    assert!(!tel(&chef, 1).voulu(), "« desactive » : jamais ouvert seul");

    let chef = banc.chef(json!({"video": "inconnu", "options": ["--h264"], "adopter_nouveaux": true}));
    assert_eq!(chef.video_defaut(), "coredevice", "ni « video » valable ni --video, pas de WDA signé : coredevice");
    assert!(chef.adopter_nouveaux && !chef.demander_accord);
}

#[test]
fn config_illisible_refusee() {
    let banc = Banc::nouveau("illisible");
    let erreur = Chef::nouveau(banc.reglages()).err().expect("pas de ferme.json").to_string();
    assert!(erreur.contains("illisible"), "{erreur}");
    std::fs::write(banc.config(), "{ pas du json").unwrap();
    let erreur = format!("{:#}", Chef::nouveau(banc.reglages()).err().unwrap());
    assert!(erreur.contains("JSON invalide"), "{erreur}");
}

#[test]
fn verifier_signale_un_chemin_manquant() {
    let banc = Banc::nouveau("verifier");
    let mut r = banc.reglages();
    r.python = banc.dossier.join("pas-de-python");
    assert!(verifier(&r).is_ok(), "ferme.json absent : Chef::nouveau le dira");
    // Tous en session Python (moteur explicite ou mode hors de la session Rust) : refusée, avec la raison
    banc.chef(json!({"moteur": "python", "telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02", "video": "quicktime"}]}));
    let erreur = verifier(&r).unwrap_err().to_string();
    assert!(erreur.starts_with("python introuvable"), "{erreur}");
    assert!(erreur.contains("01, 02"), "{erreur}");
    r.python = "/bin/sh".into();
    r.script = banc.dossier.join("pas-de-script.py");
    assert!(verifier(&r).unwrap_err().to_string().starts_with("ios_scrcpy.py introuvable"));
    // Un seul en Python : la ferme démarre quand même (avertissement), les autres passent par la session Rust
    banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02", "video": "quicktime"}]}));
    assert!(verifier(&r).is_ok());
}

#[test]
fn moteur_rust_par_defaut_pour_les_modes_qu_il_sait_faire() {
    assert!(MODES_RUST.contains(&"wda"));
    for mode in MODES_VIDEO {
        let attendu = if MODES_RUST.contains(&mode) { Moteur::Rust } else { Moteur::Python };
        assert_eq!(moteur_pour(None, None, mode), attendu, "sans « moteur » : {mode}");
        assert_eq!(moteur_pour(Some("rust"), None, mode), attendu, "« rust » demandé mais mode {mode}");
        assert_eq!(moteur_pour(None, Some("rust"), mode), attendu);
        assert_eq!(moteur_pour(None, Some("auto"), mode), attendu, "valeur inconnue : comme rien");
        assert_eq!(moteur_pour(Some("python"), None, mode), Moteur::Python, "« python » toujours suivi");
        assert_eq!(moteur_pour(None, Some("python"), mode), Moteur::Python);
    }
    assert_eq!(moteur_pour(Some("rust"), Some("python"), "wda"), Moteur::Rust, "le téléphone passe devant la ferme");
    assert_eq!(moteur_pour(Some("python"), Some("rust"), "wda"), Moteur::Python);

    let config = json!({"options": ["--h264", "--video", "wda"], "telephones": [
        {"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02", "video": "quicktime"}, {"udid": "C", "moteur": "python"},
        {"udid": "D", "nom": "04", "video": "inconnu"}]});
    assert_eq!(besoins_python(&config), ["02", "C"], "--video des options, « video » du téléphone, moteur");
    assert_eq!(besoins_python(&json!({"video": "quicktime", "telephones": [{"udid": "A"}, {"udid": "B", "video": "wda"}]})), ["A"]);
    assert!(besoins_python(&json!({"telephones": []})).is_empty());
    assert!(besoins_python(&json!({})).is_empty());

    let banc = Banc::nouveau("moteur");
    let chef = banc.chef(config);
    let moteurs: Vec<Moteur> = (0..4).map(|i| tel(&chef, i).moteur(&chef)).collect();
    assert_eq!(moteurs, [Moteur::Rust, Moteur::Python, Moteur::Python, Moteur::Rust]);
    let r = chef.resume();
    let noms: Vec<&str> = r["telephones"].as_array().unwrap().iter().map(|t| t["moteur"].as_str().unwrap()).collect();
    assert_eq!(noms, ["rust", "python", "python", "rust"]);
    assert_eq!(r["modes_rust"], json!(MODES_RUST));
}

#[test]
fn trouver_par_nom_udid_ou_cle() {
    let banc = Banc::nouveau("trouver");
    let chef = banc.chef(json!({"telephones": [{"udid": "00008101-000A1B2C3D4E5F60", "nom": "iphone-01"}]}));
    for cle in ["iphone-01", " iphone-01 ", "00008101-000A1B2C3D4E5F60", "00008101000a1b2c3d4e5f60"] {
        assert!(chef.trouver(cle).is_some(), "{cle}");
    }
    assert!(chef.trouver("iphone-02").is_none());
}

// ---------------------------------------------------------------------------------------------------------
// Ligne de commande des sessions

#[test]
fn arguments_options_fusionnees_et_dernier_video() {
    let banc = Banc::nouveau("arguments");
    let chef = banc.chef(json!({
        "options": ["--video", "quicktime", "--h264", "--ips", "30"],
        "telephones": [
            {"udid": "A", "jeton": "ja"},
            {"udid": "B", "jeton": "jb", "port": 8800, "video": "captures", "options": ["--port-wda", "8101", "--video", "wda"]},
        ],
    }));
    let (a, b) = (tel(&chef, 0), tel(&chef, 1));
    let args_a = a.arguments(&chef);
    assert_eq!(
        args_a,
        ["-u", "A", "--sans-fenetre", "--ecoute", "127.0.0.1", "--port", "8750", "--jeton=ja",
         "--video", "quicktime", "--h264", "--ips", "30", "--video", "quicktime"]
    );
    let args_b = b.arguments(&chef);
    assert_eq!(&args_b[8..13], ["--video", "quicktime", "--h264", "--ips", "30"], "options de la ferme d'abord");
    assert_eq!(&args_b[13..17], ["--port-wda", "8101", "--video", "wda"], "puis celles du téléphone");
    assert_eq!(video_retenue(&args_b), "captures", "le choix fait pour ce téléphone l'emporte");

    // Image par défaut choisie dans l'app : passe devant les options de la ferme, pas devant le choix du téléphone
    *chef.video_ferme.lock().unwrap() = Some("coredevice".into());
    assert_eq!(video_retenue(&a.arguments(&chef)), "coredevice");
    assert_eq!(video_retenue(&b.arguments(&chef)), "captures");
    assert!(a.arguments(&chef).contains(&"--h264".to_owned()), "H.264 transmis aux sessions");
}

#[test]
fn arguments_toujours_un_mode_video() {
    let banc = Banc::nouveau("toujours-video");
    let chef = banc.chef(json!({"options": ["--h264"], "telephones": [{"udid": "A"}]}));
    assert_eq!(video_retenue(&tel(&chef, 0).arguments(&chef)), "coredevice", "sans lui, ios-scrcpy prendrait QuickTime sur Mac");
}

// ---------------------------------------------------------------------------------------------------------
// Réglages de l'image

#[tokio::test]
async fn reglages_video_lus_puis_reecrits() {
    let banc = Banc::nouveau("reglages-video");
    let chef = banc.chef(json!({
        "options": ["--video", "wda", "-q", "40", "--ips", "30", "--h264", "--autre", "x"],
        "telephones": [{"udid": "A", "nom": "01"}],
    }));
    let r = chef.reglages_video();
    assert_eq!(r["h264"], true);
    assert_eq!(r["ips"], 30.0);
    assert_eq!(r["qualite"], 40.0, "-q vaut --qualite");
    assert_eq!(r["echelle"], Value::Null);
    let cles: HashSet<&str> = r.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(cles, HashSet::from(["h264", "ips", "echelle", "debit", "qualite", "ips_cache", "echelle_cache", "debit_cache"]));

    let relancees = chef.regler_reglages_video(&json!({"h264": false, "ips": 59.6, "debit": 2.5, "qualite": 70}), false).await.unwrap();
    assert_eq!(relancees, 0);
    let attendu = ["--video", "wda", "--autre", "x", "--ips", "60", "--debit", "2.5", "--qualite", "70"];
    assert_eq!(*chef.options.lock().unwrap(), attendu, "anciens réglages retirés avec leur valeur, les autres options gardées");
    let config = banc.lire_config();
    assert_eq!(config["options"], json!(attendu));
    assert_eq!(config["telephones"][0]["nom"], "01", "le reste de ferme.json est gardé");
    assert!(!banc.config().with_extension("json.nouveau").exists());

    for faux in [json!({"ips": 0}), json!({"ips": 1001}), json!({"debit": -2})] {
        let erreur = chef.regler_reglages_video(&faux, false).await.unwrap_err().to_string();
        assert!(erreur.contains("hors limites"), "{erreur}");
    }
    assert_eq!(*chef.options.lock().unwrap(), attendu, "une valeur refusée ne change rien");
    assert_eq!(banc.lire_config()["options"], json!(attendu));
}

// ---------------------------------------------------------------------------------------------------------
// Relances espacées

/// Un échec « lent » (session lancée il y a plus d'une minute) à l'instant `t`.
fn echec_lent(e: &mut Etat, t: Instant) -> u64 {
    e.lance_a = t - Duration::from_secs(90);
    e.compter_echec("panne", t)
}

#[test]
fn relances_0_15_30_puis_60_s() {
    let banc = Banc::nouveau("attentes");
    let chef = banc.chef(json!({"telephones": [{"udid": "A"}]}));
    let t = tel(&chef, 0);
    let mut e = t.etat.lock().unwrap();
    let debut = Instant::now();
    let attentes: Vec<u64> = (1..=6).map(|i| echec_lent(&mut e, debut + Duration::from_secs(120 * i))).collect();
    assert_eq!(attentes, [0, 15, 30, 60, 60, 60]);
    assert_eq!((e.relances, e.echecs), (6, 6));
    assert_eq!(e.panne, "panne");
    assert_eq!(e.attendre_jusqua, Some(debut + Duration::from_secs(720 + 60)));
    assert!(e.rapides.is_empty(), "un échec après plus d'une minute n'est pas une sortie rapide");
}

#[test]
fn ouvrir_remet_les_relances_a_zero() {
    let banc = Banc::nouveau("ouvrir-zero");
    let chef = banc.chef(json!({"telephones": [{"udid": "A"}]}));
    let t = tel(&chef, 0);
    let debut = Instant::now();
    for i in 1..=3 {
        echec_lent(&mut t.etat.lock().unwrap(), debut + Duration::from_secs(120 * i));
    }
    t.ouvrir();
    let mut e = t.etat.lock().unwrap();
    assert_eq!((e.echecs, e.attendre_jusqua, e.relances), (0, None, 3), "la personne relance : plus d'attente, le compte des relances reste");
    assert_eq!(echec_lent(&mut e, debut + Duration::from_secs(600)), 0);
}

#[test]
fn liste_usb_muette_ne_lance_personne() {
    let mut liste = None;
    crate::retenir_liste(&mut liste, Some(HashSet::from(["A".to_owned()])));
    crate::retenir_liste(&mut liste, None);
    assert_eq!(liste, Some(HashSet::from(["A".to_owned()])), "pas de réponse : B reste débranché");
    crate::retenir_liste(&mut liste, Some(HashSet::new()));
    assert_eq!(liste, Some(HashSet::new()), "réponse vide : tous débranchés");
}

#[test]
fn rebranche_repart_sans_attendre() {
    let banc = Banc::nouveau("rebranche-zero");
    let chef = banc.chef(json!({"telephones": [{"udid": "A"}]}));
    let t = tel(&chef, 0);
    let mut e = t.etat.lock().unwrap();
    for _ in 0..4 {
        echec_lent(&mut e, Instant::now());
    }
    e.absent_depuis = Some(Instant::now());
    e.revenu_usb();
    assert!(e.attendre_jusqua.is_some() && e.echecs == 4, "simple clignotement : l'attente reste");
    e.absent_depuis = Some(il_y_a(60));
    e.revenu_usb();
    assert_eq!((e.echecs, e.attendre_jusqua, e.absent_depuis), (0, None, None));
}

#[test]
fn clignotement_espace_les_relances() {
    let banc = Banc::nouveau("clignote");
    let chef = banc.chef(json!({"telephones": [{"udid": "A"}]}));
    let t = tel(&chef, 0);
    let mut e = t.etat.lock().unwrap();
    let debut = Instant::now();
    let mut horloge = 0;
    // Sorties rapides (moins d'une minute après le lancement), la personne rouvrant à chaque fois (échecs à zéro)
    let mut rapide = |e: &mut Etat| {
        horloge += 5;
        let t = debut + Duration::from_secs(horloge);
        e.lance_a = t - Duration::from_secs(3);
        e.echecs = 0;
        e.compter_echec("sortie rapide", t)
    };
    let mut paliers = Vec::new();
    for _ in 0..5 {
        for _ in 0..5 {
            assert_eq!(rapide(&mut e), 0);
        }
        paliers.push(rapide(&mut e));
    }
    assert_eq!(paliers, [10, 20, 40, 60, 60], "6 sorties rapides en 10 min : 10 s, puis le double, 60 s au plus");
    assert_eq!(e.niveau_clignote, 5);

    // Des sorties rapides espacées de plus de 10 min ne s'additionnent pas
    e.niveau_clignote = 0;
    e.rapides.clear();
    for i in 0..10 {
        let t = debut + Duration::from_secs(10_000 + 601 * i);
        e.lance_a = t - Duration::from_secs(1);
        e.echecs = 0;
        assert_eq!(e.compter_echec("rare", t), 0);
    }
    assert_eq!(e.niveau_clignote, 0);
}

#[test]
fn echec_note_dans_le_journal_de_la_ferme() {
    let banc = Banc::nouveau("echec-journal");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let t = tel(&chef, 0);
    t.etat.lock().unwrap().lance_a = il_y_a(120);
    t.echec(&chef, "session arrêtée : code 3");
    t.echec(&chef, "session arrêtée : code 3");
    let ev = chef.evenements.lock().unwrap();
    let suites: Vec<&str> = ev.iter().map(|l| l["suite"].as_str().unwrap()).collect();
    assert_eq!(suites, ["nouvel essai tout de suite", "nouvel essai dans 15 s"]);
    assert_eq!(ev[0]["tel"], "01");
    let fichier = std::fs::read_to_string(banc.dossier.join("journaux/ferme.log")).unwrap();
    assert_eq!(fichier.lines().count(), 2, "une ligne JSON par événement dans ferme.log");
}

#[tokio::test]
async fn sans_cable_joignable_puis_demande_puis_rendu() {
    let banc = Banc::nouveau("sans-cable");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let t = tel(&chef, 0);
    *chef.branches.lock().unwrap() = Some(HashSet::new());
    *t.wifi.lock().unwrap() = Some("192.168.1.9".parse().unwrap());
    t.ouvrir();
    tokio::spawn(t.clone().boucle(chef.clone()));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let r = t.resume(&chef);
    // il attend qu'on le demande : pas de session dans une poche
    assert_eq!((r["etat"].as_str(), r["wifi"].as_bool(), r["par_wifi"].as_bool()), (Some("débranché"), Some(true), Some(false)), "{r}");
    assert!(r["message"].as_str().unwrap().contains("Wi-Fi"));
    t.passer_par_le_wifi();
    assert!(t.par_wifi.load(Ordering::Relaxed));
    // rendu : il redevient joignable, sans être « fermé »
    t.fermer();
    assert!(t.voulu() && !t.par_wifi.load(Ordering::Relaxed));
    // le câble revient : il passe devant
    t.passer_par_le_wifi();
    t.sur_cable();
    assert!(!t.en_wifi_seul() && !t.par_wifi.load(Ordering::Relaxed));
    t.passer_par_le_wifi();
    assert!(!t.par_wifi.load(Ordering::Relaxed), "pas joignable : rien à demander");
}

// ---------------------------------------------------------------------------------------------------------
// États sans session : débranché, attente d'Apple, en panne

#[tokio::test]
async fn etats_recherche_debranche_panne_apple_ferme() {
    let banc = Banc::nouveau("etats");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let t = tel(&chef, 0);
    *chef.branches.lock().unwrap() = Some(HashSet::new());
    t.ouvrir();
    tokio::spawn(t.clone().boucle(chef.clone()));
    // jamais vu depuis le démarrage de la ferme : débranché tout de suite, pas « recherche »
    assert!(attendre(Duration::from_secs(3), || etat_de(&t).0 == "débranché").await, "jamais vu : débranché d'emblée");
    t.vu_usb.store(true, std::sync::atomic::Ordering::Relaxed);
    t.etat.lock().unwrap().etat = "prêt".into();
    t.etat.lock().unwrap().absent_depuis = None;
    assert!(attendre(Duration::from_secs(3), || etat_de(&t).0 == "recherche").await, "absent depuis peu : on attend (USB qui clignote)");

    t.etat.lock().unwrap().absent_depuis = Some(il_y_a(GRACE_USB.as_secs() + 1));
    assert!(attendre(Duration::from_secs(4), || etat_de(&t).0 == "débranché").await);

    // Revenu après un simple clignotement, et en attente après une panne : l'attente reste
    {
        let mut e = t.etat.lock().unwrap();
        e.absent_depuis = Some(Instant::now());
        e.panne = "WDA absent".into();
        e.attendre_jusqua = Some(Instant::now() + Duration::from_secs(30));
    }
    *chef.branches.lock().unwrap() = Some(HashSet::from([t.cle.clone()]));
    assert!(attendre(Duration::from_secs(4), || etat_de(&t).0 == "en panne").await);
    let (_, message) = etat_de(&t);
    assert!(message.starts_with("WDA absent · nouvel essai dans "), "{message}");
    assert!(t.etat.lock().unwrap().absent_depuis.is_none());

    // En attente d'Apple, il n'est plus bloqué : il tourne sans WDA (CoreDevice ou captures, voir video_effective)

    t.fermer();
    assert!(attendre(Duration::from_secs(3), || etat_de(&t).0 == "fermé").await, "fermer réveille la boucle tout de suite");
    assert!(t.etat.lock().unwrap().pid.is_none(), "aucune session lancée");
    chef.arret.store(true, Ordering::Relaxed);
    t.reveil.notify_one();
}

// ---------------------------------------------------------------------------------------------------------
// File de démarrage : un à la fois, relances, priorité

/// La fausse session est prête quand son script a créé « pret-<port> ».
async fn sessions(banc: &Banc, n: usize) -> Vec<FausseSession> {
    let mut v = Vec::new();
    for _ in 0..n {
        let dossier = banc.dossier.clone();
        v.push(fausse_session(move |port| {
            if dossier.join(format!("pret-{port}")).exists() { json!({"etat": "ok"}) } else { json!({"etat": "demarrage"}) }
        }).await);
    }
    v
}

#[tokio::test]
async fn file_un_demarrage_a_la_fois_dans_l_ordre() {
    let banc = Banc::nouveau("file");
    let s = sessions(&banc, 3).await;
    std::fs::write(banc.dossier.join("code-propre"), "246810").unwrap();
    let chef = banc.chef(json!({
        "ecart": 0.3, "demarrages_ensemble": 1, "verrouiller_au_repos": false, "deverrouiller": false, "options": ["--video", "wda", "--h264"],
        "telephones": [
            {"udid": "A", "nom": "01", "port": s[0].port},
            {"udid": "B", "nom": "02", "port": s[1].port, "video": "captures"},
            {"udid": "C", "nom": "03", "port": s[2].port, "fichier_code": banc.dossier.join("code-propre")},
        ],
    }));
    let tels: Vec<_> = (0..3).map(|i| tel(&chef, i)).collect();
    for t in &tels {
        tokio::spawn(t.clone().boucle(chef.clone()));
        t.ouvrir();
    }

    let mut debuts: Vec<Option<Instant>> = vec![None; 3];
    let mut prets: Vec<Option<Instant>> = vec![None; 3];
    let mut ordre = Vec::new();
    let mut plus_longue_file: Vec<Value> = Vec::new();
    let mut ensemble = 0;
    let fin = Instant::now() + Duration::from_secs(20);
    while prets.iter().any(Option::is_none) && Instant::now() < fin {
        let etats: Vec<&str> = tels.iter().map(|t| etat_de(t).0).collect();
        ensemble = ensemble.max(etats.iter().filter(|e| **e == "démarrage").count());
        for (i, e) in etats.iter().enumerate() {
            if *e == "démarrage" && debuts[i].is_none() {
                debuts[i] = Some(Instant::now());
                ordre.push(i);
            }
            if *e == "prêt" && prets[i].is_none() {
                prets[i] = Some(Instant::now());
            }
        }
        let file = chef.resume()["file"].as_array().cloned().unwrap_or_default();
        if file.len() > plus_longue_file.len() {
            plus_longue_file = file;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(prets.iter().all(Option::is_some), "tous prêts en 20 s : {:?}", tels.iter().map(|t| etat_de(t)).collect::<Vec<_>>());
    assert_eq!(ensemble, 1, "jamais deux démarrages en même temps");
    assert_eq!(ordre, [0, 1, 2], "dans l'ordre de la file");
    assert_eq!(plus_longue_file, [json!("02"), json!("03")], "les autres attendent leur tour dans « file »");
    for i in 1..3 {
        let ecart = debuts[i].unwrap() - prets[i - 1].unwrap();
        assert!(ecart >= Duration::from_millis(250), "écart de {ecart:?} entre deux démarrages (0,3 s demandé)");
    }

    // Les sessions ont reçu la bonne ligne de commande et le code (par l'environnement)
    for (i, t) in tels.iter().enumerate() {
        let args: Vec<String> = banc.lire(&format!("args-{}", t.port())).unwrap().lines().map(str::to_owned).collect();
        assert_eq!(args, t.arguments(&chef));
        assert_eq!(video_retenue(&args), ["wda", "captures", "wda"][i]);
        assert_eq!(banc.lire(&format!("code-{}", t.port())).unwrap(), ["135790", "135790", "246810"][i]);
        // le WDA signé par la ferme, jamais celui qu'un ancien outil a laissé dans ~/.config/ios-scrcpy
        assert_eq!(banc.lire(&format!("wda-{}", t.port())).unwrap(), banc.dossier.join("wda.ipa").display().to_string());
        assert!(s[i].jetons.lock().unwrap().contains(&t.jeton), "la ferme parle à la session avec son jeton");
    }
    assert!(s.iter().all(|s| s.boutons().is_empty()), "ni verrouillage ni déverrouillage demandés");

    // Fermeture polie : sessions arrêtées, processus partis
    let pids: Vec<i32> = tels.iter().map(|t| t.etat.lock().unwrap().pid.unwrap() as i32).collect();
    tout_arreter(&chef).await;
    assert!(attendre(Duration::from_secs(5), || tels.iter().all(|t| etat_de(t).0 == "fermé")).await);
    assert!(pids.iter().all(|p| !processus_vivant(*p)), "sessions bien arrêtées");
    let causes: Vec<String> = chef.evenements.lock().unwrap().iter().map(|l| l["cause"].as_str().unwrap().to_owned()).collect();
    assert_eq!(causes.iter().filter(|c| *c == "prêt").count(), 3);
    assert_eq!(causes.iter().filter(|c| *c == "fermé à la demande").count(), 3);
}

/// Lit le moteur noté par la fausse session d'un port (« rust » : lancée par le faux scx).
fn moteur_lance(banc: &Banc, port: u16) -> Option<String> {
    banc.lire(&format!("moteur-{port}"))
}

/// Un port de 127.0.0.1 libre au moment de l'appel.
fn port_libre() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

#[tokio::test]
async fn ferme_sans_python_tous_en_rust_demarre() {
    let banc = Banc::nouveau("sans-python");
    let s = sessions(&banc, 2).await;
    // Ni Python, ni ios_scrcpy.py, ni go-ios sur cette machine. Le --tunnel-port d'une ancienne ferme Python reste
    // dans les options : la session Rust l'ignore, et aucun tunnel n'est demandé.
    let mut r = banc.reglages();
    r.python = banc.dossier.join("pas-de-python");
    r.script = banc.dossier.join("pas-de-script/ios_scrcpy.py");
    let config = json!({"ecart": 0.1, "verrouiller_au_repos": false, "deverrouiller": false,
        "options": ["--video", "wda", "--tunnel-port", port_libre().to_string(), "--garder-wda"],
        "go_ios": banc.dossier.join("pas-de-go-ios"),
        "telephones": [{"udid": "A", "nom": "01", "port": s[0].port}, {"udid": "B", "nom": "02", "port": s[1].port, "moteur": "rust"}]});
    std::fs::write(banc.config(), config.to_string()).unwrap();
    assert!(verifier(&r).is_ok(), "aucun iPhone n'a besoin de Python");
    let chef = banc.chef_avec(config, r);
    tokio::spawn(tunnel::boucle(chef.clone()));
    let tels: Vec<_> = (0..2).map(|i| tel(&chef, i)).collect();
    for t in &tels {
        tokio::spawn(t.clone().boucle(chef.clone()));
        t.ouvrir();
    }
    assert!(attendre(Duration::from_secs(15), || tels.iter().all(|t| etat_de(t).0 == "prêt")).await,
        "tous prêts sans Python : {:?}", tels.iter().map(|t| etat_de(t)).collect::<Vec<_>>());
    for t in &tels {
        assert_eq!(moteur_lance(&banc, t.port()).as_deref(), Some("rust"), "{} : session Rust", t.nom());
        assert_eq!(t.port_tunnel(&chef), None);
    }
    assert!(tunnel::ports_demandes(&chef).is_empty());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(chef.tunnels.lock().await.is_empty(), "aucun tunnel go-ios lancé");
    let r = chef.resume();
    assert_eq!(r["python"], false);
    assert_eq!(r["tunnel_go_ios"], Value::Null);
    tout_arreter(&chef).await;
}

#[tokio::test]
async fn un_iphone_en_python_demande_le_tunnel_go_ios() {
    let banc = Banc::nouveau("tunnel");
    let s = sessions(&banc, 2).await;
    // Un tunnel déjà en route sur le port (service ios-tunnel à part) : utilisé tel quel
    let externe = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port_tunnel = externe.local_addr().unwrap().port();
    let config = json!({"ecart": 0.1, "verrouiller_au_repos": false, "deverrouiller": false,
        "options": ["--video", "wda", "--tunnel-port", port_tunnel.to_string()],
        "go_ios": banc.dossier.join("pas-de-go-ios"),
        "telephones": [{"udid": "A", "nom": "01", "port": s[0].port}, {"udid": "B", "nom": "02", "port": s[1].port, "video": "quicktime"}]});
    let chef = banc.chef(config);
    tokio::spawn(tunnel::boucle(chef.clone()));
    let (rust, python) = (tel(&chef, 0), tel(&chef, 1));
    for t in [&rust, &python] {
        tokio::spawn(t.clone().boucle(chef.clone()));
        t.ouvrir();
    }
    assert!(attendre(Duration::from_secs(15), || etat_de(&rust).0 == "prêt" && etat_de(&python).0 == "prêt").await,
        "{:?} {:?}", etat_de(&rust), etat_de(&python));
    assert_eq!(moteur_lance(&banc, rust.port()).as_deref(), Some("rust"));
    assert_eq!(moteur_lance(&banc, python.port()).as_deref(), Some("python"), "quicktime : session Python");
    assert_eq!(tunnel::ports_demandes(&chef), HashSet::from([port_tunnel]), "seule la session Python le demande");
    let r = chef.resume();
    assert_eq!(r["python"], true);
    assert_eq!(r["tunnel_go_ios"][0]["port"], port_tunnel);
    assert_eq!(r["tunnel_go_ios"][0]["etat"], "externe", "{}", r["tunnel_go_ios"]);
    assert!(chef.tunnels.lock().await.is_empty(), "un tunnel externe n'est jamais remplacé");

    // Plus de session Python : le tunnel n'est plus demandé (il disparaît de l'API)
    python.fermer();
    assert!(attendre(Duration::from_secs(10), || chef.resume()["tunnel_go_ios"].is_null()).await);
    assert!(tunnel::ports_demandes(&chef).is_empty());
    tout_arreter(&chef).await;
    drop(externe);
}

#[tokio::test]
async fn tunnel_go_ios_lance_par_la_ferme_ou_sa_panne_dite() {
    let banc = Banc::nouveau("tunnel-lance");
    let s = sessions(&banc, 1).await;
    let port_tunnel = port_libre();
    // go-ios absent : l'iPhone en session Python dit pourquoi, sa session n'est pas lancée
    let config = json!({"ecart": 0.1, "verrouiller_au_repos": false, "moteur": "python",
        "options": ["--video", "wda", "--tunnel-port", port_tunnel.to_string()], "go_ios": banc.dossier.join("pas-de-go-ios"),
        "telephones": [{"udid": "A", "nom": "01", "port": s[0].port}]});
    let chef = banc.chef(config.clone());
    let t = tel(&chef, 0);
    tokio::spawn(t.clone().boucle(chef.clone()));
    t.ouvrir();
    assert!(attendre(Duration::from_secs(5), || etat_de(&t).0 == "en panne").await, "{:?}", etat_de(&t));
    assert!(etat_de(&t).1.starts_with("go-ios introuvable"), "{:?}", etat_de(&t));
    assert!(banc.lire(&format!("args-{}", t.port())).is_none(), "session pas lancée sans son tunnel");
    assert_eq!(chef.resume()["tunnel_go_ios"][0]["etat"], "absent");
    tout_arreter(&chef).await;

    // go-ios présent mais qui s'arrête aussitôt : lancé avec les bons arguments, la panne est dite
    let faux = banc.dossier.join("faux-ios");
    std::fs::write(&faux, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n", banc.dossier.join("args-go-ios").display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&faux, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut config = config;
    config["go_ios"] = json!(faux);
    let chef = banc.chef(config);
    let erreur = tunnel::assurer(&chef, port_tunnel).await.unwrap_err().to_string();
    assert!(erreur.starts_with("tunnel go-ios arrêté au démarrage"), "{erreur}");
    let args = banc.lire("args-go-ios").unwrap();
    let args: Vec<&str> = args.lines().collect();
    assert_eq!(&args[..4], ["tunnel", "start", "--userspace", &format!("--tunnel-info-port={port_tunnel}")]);
    assert!(args[4].starts_with("--pair-record-path="));
    assert_eq!(chef.resume()["tunnel_go_ios"][0]["etat"], "en panne");

    // « tunnel_go_ios »: false : jamais lancé par la ferme
    let chef = banc.chef(json!({"tunnel_go_ios": false, "go_ios": faux, "telephones": []}));
    std::fs::remove_file(banc.dossier.join("args-go-ios")).unwrap();
    assert!(tunnel::assurer(&chef, port_tunnel).await.unwrap_err().to_string().contains("ios-tunnel"));
    assert!(banc.lire("args-go-ios").is_none());
}

#[test]
fn tunnel_demande_seulement_par_une_session_python_voulue_et_branchee() {
    let banc = Banc::nouveau("tunnel-demande");
    let chef = banc.chef(json!({"options": ["--tunnel-port", "60105"], "telephones": [
        {"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02", "video": "quicktime"},
        {"udid": "C", "nom": "03", "moteur": "python", "options": ["--tunnel-port", "60200"]}]}));
    assert!(tunnel::ports_demandes(&chef).is_empty(), "rien d'ouvert");
    for i in 0..3 {
        tel(&chef, i).etat.lock().unwrap().voulu = true;
    }
    assert_eq!(tunnel::ports_demandes(&chef), HashSet::from([60105, 60200]), "le dernier --tunnel-port l'emporte");
    assert_eq!(tel(&chef, 0).port_tunnel(&chef), None, "session Rust : pas de tunnel go-ios");
    *chef.branches.lock().unwrap() = Some(HashSet::from(["C".to_owned()]));
    assert_eq!(tunnel::ports_demandes(&chef), HashSet::from([60200]), "iPhone débranché : pas de session, pas de tunnel");
    *chef.branches.lock().unwrap() = Some(HashSet::new());
    assert!(tunnel::ports_demandes(&chef).is_empty());
}

#[test]
fn python_absent_seulement_pour_ses_iphones() {
    let banc = Banc::nouveau("python-absent");
    let mut r = banc.reglages();
    r.python = banc.dossier.join("pas-de-python");
    let chef = banc.chef_avec(json!({"telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02", "video": "quicktime"}]}), r);
    let erreur = format!("{:#}", tel(&chef, 1).lancer(&chef).err().expect("session Python impossible"));
    assert!(erreur.starts_with("python introuvable") && erreur.contains("« quicktime »") && erreur.contains("wda"), "{erreur}");
}

#[tokio::test]
async fn quicktime_refuse_sans_python() {
    let banc = Banc::nouveau("quicktime-sans-python");
    let mut r = banc.reglages();
    r.python = banc.dossier.join("pas-de-python");
    let chef = banc.chef_avec(json!({"telephones": [{"udid": "A", "nom": "01"}]}), r);
    assert_eq!(chef.resume()["quicktime"], json!(false));
    let erreur = format!("{:#}", chef.regler_video(&tel(&chef, 0), "quicktime").await.unwrap_err());
    assert!(erreur.contains("session Python"), "{erreur}");
    // rien changé : l'iPhone garde son mode
    assert!(tel(&chef, 0).video.lock().unwrap().is_none());
}

#[tokio::test]
async fn panne_au_demarrage_relance_puis_attend() {
    let banc = Banc::nouveau("panne");
    let s = sessions(&banc, 1).await;
    banc.mode(s[0].port, "panne");
    let chef = banc.chef(json!({"ecart": 0.1, "verrouiller_au_repos": false, "telephones": [{"udid": "A", "nom": "01", "port": s[0].port}]}));
    let t = tel(&chef, 0);
    tokio::spawn(t.clone().boucle(chef.clone()));
    t.ouvrir();

    assert!(attendre(Duration::from_secs(10), || t.etat.lock().unwrap().relances == 2 && etat_de(&t).0 == "en panne").await,
        "deux échecs : {:?}", etat_de(&t));
    let (_, message) = etat_de(&t);
    assert!(message.starts_with("arrêtée au démarrage : Erreur simulée : WDA absent (jeton …"), "dernière ligne parlante du journal : {message}");
    let reste: f64 = message.rsplit("nouvel essai dans ").next().unwrap().trim_end_matches(" s").parse().unwrap();
    assert!((13.0..=15.0).contains(&reste), "{message}");
    let suites: Vec<String> = chef.evenements.lock().unwrap().iter().map(|l| l["suite"].as_str().unwrap().to_owned()).collect();
    assert_eq!(suites, ["nouvel essai tout de suite", "nouvel essai dans 15 s"]);
    let tout = format!("{}{:?}", chef.resume(), chef.evenements.lock().unwrap());
    assert!(!tout.contains("secret123"), "un jeton de la session ne sort jamais du journal");

    // La personne rouvre : nouvel essai tout de suite, sans attendre les 15 s
    t.ouvrir();
    assert!(attendre(Duration::from_secs(5), || t.etat.lock().unwrap().relances == 3).await);
    tout_arreter(&chef).await;
}

/// Par défaut, un iPhone bloqué ne fait attendre personne (hub rebranché, 2026-12-17).
#[tokio::test]
async fn demarrages_tous_ensemble() {
    let banc = Banc::nouveau("ensemble");
    let s = sessions(&banc, 3).await;
    banc.mode(s[0].port, "panne-une-fois"); // sa relance ne devient jamais prête
    let chef = banc.chef(json!({"verrouiller_au_repos": false, "telephones": [
        {"udid": "A", "nom": "01", "port": s[0].port}, {"udid": "B", "nom": "02", "port": s[1].port}, {"udid": "C", "nom": "03", "port": s[2].port},
    ]}));
    let tels: Vec<_> = (0..3).map(|i| tel(&chef, i)).collect();
    for t in &tels {
        tokio::spawn(t.clone().boucle(chef.clone()));
        t.ouvrir();
    }
    let mut ensemble = 0;
    let prets = attendre(Duration::from_secs(10), || {
        ensemble = ensemble.max(tels.iter().filter(|t| etat_de(t).0 == "démarrage").count());
        tels[1..].iter().all(|t| etat_de(t).0 == "prêt")
    }).await;
    assert!(prets, "B et C prêts pendant que A échoue : {:?}", tels.iter().map(|t| etat_de(t)).collect::<Vec<_>>());
    assert!(ensemble >= 2, "démarrés en même temps : {ensemble}");
    let ports: HashSet<u16> = tels.iter().map(|t| t.port()).collect();
    assert_eq!(ports.len(), 3, "un port chacun");
    tout_arreter(&chef).await;
}

#[tokio::test]
async fn demarrage_demande_passe_devant_une_relance() {
    let banc = Banc::nouveau("priorite");
    let s = sessions(&banc, 2).await;
    banc.mode(s[0].port, "panne-une-fois"); // A : échoue, puis sa relance reste muette (jamais prête)
    let chef = banc.chef(json!({"ecart": 0.2, "demarrages_ensemble": 1, "verrouiller_au_repos": false, "telephones": [
        {"udid": "A", "nom": "01", "port": s[0].port}, {"udid": "B", "nom": "02", "port": s[1].port},
    ]}));
    let (a, b) = (tel(&chef, 0), tel(&chef, 1));
    tokio::spawn(a.clone().boucle(chef.clone()));
    tokio::spawn(b.clone().boucle(chef.clone()));
    a.ouvrir();
    assert!(attendre(Duration::from_secs(10), || a.etat.lock().unwrap().relances == 1
        && etat_de(&a).0 == "démarrage" && a.en_relance.load(Ordering::SeqCst)).await, "A en relance : {:?}", etat_de(&a));
    let pid_relance = a.etat.lock().unwrap().pid.unwrap() as i32;

    // La personne ouvre B (changement de mode, bouton) : prioritaire
    b.prioritaire.store(true, Ordering::SeqCst);
    b.ouvrir();
    let mut etats_a = HashSet::new();
    let pret = attendre(Duration::from_secs(5), || {
        etats_a.insert(etat_de(&a).0);
        etat_de(&b).0 == "prêt"
    }).await;
    assert!(pret, "B prêt sans attendre les 45 s de la relance de A : {:?}", etat_de(&b));
    assert!(!processus_vivant(pid_relance), "la relance abandonnée est arrêtée");
    assert!(etats_a.contains("en file") && !etats_a.contains("prêt"), "A attend derrière B : {etats_a:?}");
    assert_eq!(a.etat.lock().unwrap().relances, 1, "céder la place n'est pas une panne");
    assert_eq!(chef.prioritaires.load(Ordering::SeqCst), 0);
    // A reprend sa place ensuite
    assert!(attendre(Duration::from_secs(5), || etat_de(&a).0 == "démarrage").await);
    tout_arreter(&chef).await;
}

// ---------------------------------------------------------------------------------------------------------
// Verrouillage au repos

async fn chef_ecran(banc: &Banc) -> (Arc<Chef>, Arc<Telephone>, FausseSession) {
    let s = fausse_session(|_| json!({"etat": "ok"})).await;
    let chef = banc.chef(json!({"repos": 60, "telephones": [{"udid": "A", "nom": "01", "port": s.port}]}));
    let t = tel(&chef, 0);
    (chef, t, s)
}

const DEVERROUILLER: &str = r#"POST /bouton {"nom":"deverrouiller"}"#;
const VERROUILLER: &str = r#"POST /bouton {"nom":"verrouiller"}"#;

#[tokio::test]
async fn repos_regarder_ne_deverrouille_pas() {
    let banc = Banc::nouveau("repos-regarde");
    let (chef, t, s) = chef_ecran(&banc).await;
    t.suivre_usage(&chef, &json!({"regardee": true, "inactif": 0.5})).await;
    t.suivre_usage(&chef, &json!({"suiveurs": 1})).await;
    assert!(s.boutons().is_empty(), "ouvrir la fiche ou suivre l'écran ne déverrouille rien");
    assert!(t.etat.lock().unwrap().regardee);
    {
        let mut e = t.etat.lock().unwrap();
        e.deverrouille = true;
        e.dernier_usage = il_y_a(600);
    }
    t.suivre_usage(&chef, &json!({"regardee": true})).await;
    assert!(s.boutons().is_empty(), "regardé et déjà ouvert : reste ouvert");
    assert!(t.etat.lock().unwrap().dernier_usage.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn repos_une_carte_garde_ouvert_sans_deverrouiller() {
    let banc = Banc::nouveau("repos-carte");
    let (chef, t, s) = chef_ecran(&banc).await;
    t.suivre_usage(&chef, &json!({"apercus": 2})).await;
    assert!(s.boutons().is_empty(), "une carte en direct ne déverrouille rien");
    {
        let mut e = t.etat.lock().unwrap();
        e.deverrouille = true;
        e.dernier_usage = il_y_a(600);
    }
    t.suivre_usage(&chef, &json!({"apercus": 1})).await;
    assert!(s.boutons().is_empty(), "mais garde ouvert un iPhone déjà ouvert");
    assert!(t.etat.lock().unwrap().dernier_usage.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn repos_reverrouille_apres_le_delai() {
    let banc = Banc::nouveau("repos-delai");
    let (chef, t, s) = chef_ecran(&banc).await;
    let ouvert_depuis = |secondes| {
        let mut e = t.etat.lock().unwrap();
        e.deverrouille = true;
        e.dernier_usage = il_y_a(secondes);
    };
    ouvert_depuis(30);
    t.suivre_usage(&chef, &json!({})).await;
    assert!(s.boutons().is_empty(), "30 s sans personne, repos à 60 s : encore ouvert");

    ouvert_depuis(120);
    t.suivre_usage(&chef, &json!({"inactif": 10.0})).await;
    assert!(s.boutons().is_empty(), "touché il y a 10 s sur l'iPhone : encore ouvert");
    let usage = t.etat.lock().unwrap().dernier_usage.elapsed();
    assert!((Duration::from_secs(9)..Duration::from_secs(15)).contains(&usage), "les 60 s partent du geste, pas de sa lecture : {usage:?}");

    ouvert_depuis(61);
    t.suivre_usage(&chef, &json!({"inactif": 300.0})).await;
    assert_eq!(s.boutons(), [VERROUILLER]);
    assert!(!t.etat.lock().unwrap().deverrouille);

    *chef.repos.lock().unwrap() = Duration::ZERO;
    ouvert_depuis(3600);
    t.suivre_usage(&chef, &json!({})).await;
    assert_eq!(s.boutons().len(), 1, "repos à 0 : jamais reverrouillé");
}

/// Déverrouillé sans la ferme (page de la session, automatisation, main) : elle ne le sait pas, mais l'usage se voit.
#[tokio::test]
async fn repos_verrouille_ce_que_la_ferme_n_a_pas_ouvert() {
    let banc = Banc::nouveau("repos-ailleurs");
    let (chef, t, s) = chef_ecran(&banc).await;
    assert!(t.verrouiller().await);
    let une = s.boutons().len();
    let vieillir = |secondes| {
        let mut e = t.etat.lock().unwrap();
        e.dernier_usage = il_y_a(secondes);
        e.verrouille_a = Some(il_y_a(secondes));
    };
    // la session compte notre propre appui comme un geste : il ne relance pas le compte
    t.suivre_usage(&chef, &json!({"inactif": 0})).await;
    vieillir(120);
    t.suivre_usage(&chef, &json!({"inactif": 120})).await;
    assert_eq!(s.boutons().len(), une, "verrouillé et plus utilisé : rien à refaire");
    // un geste depuis, puis 60 s
    vieillir(300);
    t.suivre_usage(&chef, &json!({"inactif": 30})).await;
    assert_eq!(s.boutons().len(), une, "geste il y a 30 s : encore ouvert");
    t.suivre_usage(&chef, &json!({"inactif": 60})).await;
    assert_eq!(s.boutons().len(), une);
    t.etat.lock().unwrap().dernier_usage = il_y_a(61);
    t.suivre_usage(&chef, &json!({"inactif": 61})).await;
    assert_eq!(s.boutons().len(), une + 1, "60 s après le geste : verrouillé, sans que la ferme l'ait ouvert");
    // opération en cours (raccourci, photos…) : jamais verrouillé au milieu
    vieillir(300);
    t.etat.lock().unwrap().a_verrouiller = true;
    t.suivre_usage(&chef, &json!({"occupe": true, "inactif": 300})).await;
    assert_eq!(s.boutons().len(), une + 1);
}

/// Tenu en main : jamais verrouillé sous les doigts, puis verrouillé 5 min après le dernier toucher.
#[tokio::test]
async fn repos_iphone_tenu_en_main() {
    let banc = Banc::nouveau("repos-main");
    let (chef, t, s) = chef_ecran(&banc).await;
    let usage = |secondes| t.etat.lock().unwrap().dernier_usage = il_y_a(secondes);
    t.etat.lock().unwrap().lance_a = il_y_a(3000);
    usage(600);
    t.suivre_usage(&chef, &json!({"inactif": 600, "main": 3})).await;
    t.suivre_usage(&chef, &json!({"inactif": 840, "main": 240})).await;
    assert!(s.boutons().is_empty(), "lu sans toucher depuis 4 min : encore ouvert");
    t.suivre_usage(&chef, &json!({"inactif": 900, "main": 300})).await;
    assert_eq!(s.boutons(), [VERROUILLER]);
    // repris en main après un verrouillage : pris en compte aussi
    t.suivre_usage(&chef, &json!({"main": 2})).await;
    assert!(t.etat.lock().unwrap().a_verrouiller);
    assert_eq!(s.boutons().len(), 1);
}

/// Touché seulement pendant qu'on le branche : éteint au repos comme les autres, pas 5 min plus tard.
#[tokio::test]
async fn repos_iphone_touche_au_branchement() {
    let banc = Banc::nouveau("repos-branche");
    let (chef, t, s) = chef_ecran(&banc).await;
    {
        let mut e = t.etat.lock().unwrap();
        e.lance_a = il_y_a(100);
        e.dernier_usage = il_y_a(90);
    }
    t.suivre_usage(&chef, &json!({"main": 30})).await;
    assert!(s.boutons().is_empty(), "touché il y a 30 s : encore un peu");
    t.etat.lock().unwrap().dernier_usage = il_y_a(90);
    t.suivre_usage(&chef, &json!({"main": 70})).await;
    assert_eq!(s.boutons(), [VERROUILLER]);
}

/// Branché à l'instant et reposé : éteint 15 s après le dernier toucher ; plus tard, le délai habituel.
#[tokio::test]
async fn repos_iphone_branche_a_l_instant() {
    let banc = Banc::nouveau("repos-instant");
    let (chef, t, s) = chef_ecran(&banc).await;
    let branche = |secondes, usage| {
        let mut e = t.etat.lock().unwrap();
        e.lance_a = il_y_a(secondes);
        e.branche_a = Some(il_y_a(secondes));
        e.dernier_usage = il_y_a(usage);
        e.a_verrouiller = true;
    };
    branche(60, 40);
    t.suivre_usage(&chef, &json!({"main": 5})).await;
    assert!(s.boutons().is_empty(), "touché il y a 5 s");
    branche(60, 40);
    t.suivre_usage(&chef, &json!({"main": 16})).await;
    assert_eq!(s.boutons(), [VERROUILLER]);
    branche(600, 40);
    t.suivre_usage(&chef, &json!({})).await;
    assert_eq!(s.boutons().len(), 1, "branché depuis 10 min : 60 s comme les autres");
}

/// Écran resté allumé (la session répond une erreur) : réessayé après le même délai, puis abandonné.
#[tokio::test]
async fn repos_verrouillage_rate_reessaye() {
    let banc = Banc::nouveau("repos-rate");
    let (chef, t, s) = chef_ecran(&banc).await;
    s.refuse.store(true, Ordering::SeqCst);
    t.etat.lock().unwrap().deverrouille = true;
    for n in 1..=VERROUS_RATES_MAX as usize {
        t.etat.lock().unwrap().dernier_usage = il_y_a(61);
        t.suivre_usage(&chef, &json!({})).await;
        assert_eq!(s.boutons().len(), n);
        t.suivre_usage(&chef, &json!({})).await;
        assert_eq!(s.boutons().len(), n, "pas deux essais de suite");
        assert_eq!(t.etat.lock().unwrap().deverrouille, n < VERROUS_RATES_MAX as usize, "toujours ouvert pour la ferme");
    }
    t.etat.lock().unwrap().dernier_usage = il_y_a(600);
    t.suivre_usage(&chef, &json!({})).await;
    assert_eq!(s.boutons().len(), VERROUS_RATES_MAX as usize, "abandonné jusqu'au prochain usage");
    s.refuse.store(false, Ordering::SeqCst);
    t.suivre_usage(&chef, &json!({"regardee": true})).await;
    t.etat.lock().unwrap().dernier_usage = il_y_a(61);
    t.suivre_usage(&chef, &json!({})).await;
    assert_eq!(s.boutons().len(), VERROUS_RATES_MAX as usize + 1);
    assert!(!t.etat.lock().unwrap().a_verrouiller);
}

#[tokio::test]
async fn repos_garde_ouvert_sur_demande() {
    let banc = Banc::nouveau("repos-garde");
    let (chef, t, s) = chef_ecran(&banc).await;
    t.etat.lock().unwrap().garder_jusqua = Some(Instant::now() + Duration::from_secs(60));
    t.suivre_usage(&chef, &json!({})).await;
    assert!(s.a_recu(DEVERROUILLER), "« garder déverrouillé » demandé depuis l'app");
    t.etat.lock().unwrap().dernier_usage = il_y_a(600);
    t.suivre_usage(&chef, &json!({})).await;
    assert!(!s.a_recu(VERROUILLER), "pas reverrouillé tant que la garde court");
}

// ---------------------------------------------------------------------------------------------------------
// API HTTP

#[tokio::test]
async fn api_jeton_obligatoire() {
    let banc = Banc::nouveau("api-jeton");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    for cible in ["/api/ferme", "/api/ferme?jeton=", "/api/ferme?jeton=faux", "/api/ferme?jeton=jeton+essai/=", "/api/ferme?jeton=jeton%2Bessai%2F%3E"] {
        assert_eq!(appeler(port, "GET", cible, None).await, (403, json!({"erreur": "jeton"})), "{cible}");
    }
    let (code, ferme) = appeler(port, "GET", &format!("/api/ferme?jeton={JETON_API_URL}"), None).await;
    assert_eq!(code, 200);
    assert_eq!(ferme["telephones"][0]["nom"], "01");
    let (code, ferme) = appeler(port, "GET", &format!("/api/ferme?tel=01&jeton={JETON_API_URL}&x=1"), None).await;
    assert_eq!((code, ferme["telephones"].as_array().map(Vec::len)), (200, Some(1)), "jeton n'importe où dans l'adresse");
    let (code, _) = poster(port, "/api/ouvrir", json!({"tel": "01"})).await;
    assert_eq!(code, 200);

    // Sans jeton configuré (écoute locale seulement), l'API est ouverte
    let mut r = banc.reglages();
    r.jeton_api = String::new();
    let ouverte = Chef::nouveau(r).unwrap();
    let port = api(&ouverte).await;
    assert_eq!(appeler(port, "GET", "/api/ferme", None).await.0, 200);
}

#[tokio::test]
async fn api_routes_inconnues_et_corps_invalide() {
    let banc = Banc::nouveau("api-erreurs");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    let j = format!("?jeton={JETON_API_URL}");
    assert_eq!(appeler(port, "GET", &format!("/{j}"), None).await.1["ferme"], "scx");
    assert_eq!(appeler(port, "GET", &format!("/api/rien{j}"), None).await.0, 404);
    assert_eq!(appeler(port, "DELETE", &format!("/api/ferme{j}"), None).await.0, 404);
    let (code, v) = appeler(port, "POST", &format!("/api/ouvrir{j}"), Some("{pas du json")).await;
    assert_eq!(code, 400);
    assert!(v["erreur"].as_str().unwrap().contains("JSON attendu"));
    assert_eq!(poster(port, "/api/ouvrir", json!({"tel": "inconnu"})).await, (404, json!({"erreur": "téléphone inconnu : inconnu"})));
    assert_eq!(poster(port, "/api/relancer_session", json!({})).await.0, 404);
    assert_eq!(appeler(port, "GET", &format!("/api/vignette{j}&tel=01"), None).await, (409, json!({"erreur": "pas prêt"})));
    assert_eq!(poster(port, "/api/tester", json!({"tel": "01"})).await.0, 409, "aucun appel à une session pas prête");
    assert_eq!(poster(port, "/api/adopter", json!({"udid": "X"})).await.0, 404);
    assert_eq!(poster(port, "/api/ignorer", json!({"udid": "X"})).await.0, 404);
}

#[tokio::test]
async fn api_ouvrir_fermer() {
    let banc = Banc::nouveau("api-ouvrir");
    let chef = banc.chef(json!({"telephones": [{"udid": "00008101-000A1B2C3D4E5F60", "nom": "01"}, {"udid": "B", "nom": "02"}]}));
    let port = api(&chef).await;
    let (code, v) = poster(port, "/api/ouvrir", json!({"tel": "*"})).await;
    assert_eq!(code, 200);
    assert_eq!(v["telephones"].as_array().unwrap().len(), 2);
    assert!(tel(&chef, 0).voulu() && tel(&chef, 1).voulu());
    let (code, v) = poster(port, "/api/fermer", json!({"tel": "00008101000a1b2c3d4e5f60"})).await;
    assert_eq!((code, v["telephones"][0]["voulu"].clone()), (200, json!(false)));
    assert!(!tel(&chef, 0).voulu() && tel(&chef, 1).voulu());
}

#[tokio::test]
async fn api_deverrouiller_verrouiller() {
    let banc = Banc::nouveau("api-ecran");
    let s = fausse_session(|_| json!({"etat": "ok"})).await;
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01", "port": s.port}, {"udid": "B", "nom": "02"}]}));
    let port = api(&chef).await;
    let t = tel(&chef, 0);
    assert_eq!(poster(port, "/api/deverrouiller", json!({"tel": "01"})).await.0, 200);
    assert!(s.boutons().is_empty(), "pas prêt : rien envoyé");

    t.regler("prêt", "");
    let (code, v) = poster(port, "/api/deverrouiller", json!({"tel": "01", "duree": 99999})).await;
    assert_eq!((code, v["telephones"][0]["verrouille"].clone()), (200, json!(false)));
    assert_eq!(s.boutons(), [DEVERROUILLER]);
    let garde = t.etat.lock().unwrap().garder_jusqua.unwrap().saturating_duration_since(Instant::now());
    assert!(garde > Duration::from_secs(3590) && garde <= Duration::from_secs(3600), "une heure au plus : {garde:?}");

    assert_eq!(poster(port, "/api/verrouiller", json!({"tel": "01"})).await.0, 200);
    let e = t.etat.lock().unwrap();
    assert!(!e.deverrouille && e.garder_jusqua.is_none());
    assert_eq!(s.boutons().last().unwrap(), VERROUILLER);
}

/// Un iPhone qui ne s'ouvre pas : la raison revient à l'appelant, et « garder déverrouillé » n'insiste pas sans fin.
#[tokio::test]
async fn deverrouillage_rate_dit_et_limite() {
    let banc = Banc::nouveau("api-rate");
    let s = fausse_session(|_| json!({"etat": "ok"})).await;
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01", "port": s.port}]}));
    let port = api(&chef).await;
    let t = tel(&chef, 0);
    t.regler("prêt", "");
    s.refuse.store(true, Ordering::SeqCst);
    let (code, v) = poster(port, "/api/deverrouiller", json!({"tel": "01", "duree": 600})).await;
    assert_eq!((code, v["rates"][0]["nom"].clone(), v["rates"][0]["erreur"].clone()), (200, json!("01"), json!("HTTP 500")));
    assert!(t.etat.lock().unwrap().garder_jusqua.is_some(), "un essai raté : un autre");
    for _ in 0..4 {
        t.suivre_usage(&chef, &json!({})).await;
    }
    assert_eq!(s.boutons().iter().filter(|b| *b == DEVERROUILLER).count(), 2, "deux ouvertures ratées, puis plus rien");

    s.refuse.store(false, Ordering::SeqCst);
    let (_, v) = poster(port, "/api/deverrouiller", json!({"tel": "01", "duree": 600})).await;
    assert_eq!(v["rates"], json!([]));
    assert_eq!(t.etat.lock().unwrap().ouvertures_ratees, 0);
}

#[tokio::test]
async fn api_repos_et_video_defaut() {
    let banc = Banc::nouveau("api-repos");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    assert_eq!(poster(port, "/api/repos", json!({"secondes": 120})).await, (200, json!({"repos_s": 120.0})));
    assert_eq!(chef.resume()["repos_s"], 120);
    assert_eq!(banc.lire_config()["repos"], 120.0);
    for faux in [json!({"secondes": -1}), json!({"secondes": 86401}), json!({}), json!({"secondes": "60"})] {
        assert_eq!(poster(port, "/api/repos", faux.clone()).await.0, 400, "{faux}");
    }
    assert_eq!(*chef.repos.lock().unwrap(), Duration::from_secs(120));

    assert_eq!(poster(port, "/api/video_defaut", json!({"mode": "hevc"})).await.0, 400);
    assert_eq!(poster(port, "/api/video_defaut", json!({"mode": " quicktime "})).await, (200, json!({"video_defaut": "quicktime"})));
    assert_eq!(banc.lire_config()["video"], "quicktime");
    assert_eq!(chef.resume()["telephones"][0]["video"], "quicktime");
    assert_eq!(banc.lire_config()["telephones"][0]["nom"], "01");
}

#[tokio::test]
async fn api_wda_maj_auto() {
    let banc = Banc::nouveau("api-wda-maj");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    assert_eq!(chef.resume()["wda_maj_auto"], true, "oui par défaut");
    assert_eq!(poster(port, "/api/wda_maj_auto", json!({"actif": false})).await, (200, json!({"wda_maj_auto": false})));
    assert_eq!(chef.resume()["wda_maj_auto"], false);
    // les sessions le relisent dans la config
    assert_eq!(banc.lire_config()["wda_maj_auto"], false);
    assert_eq!(banc.lire_config()["telephones"][0]["nom"], "01");
    assert_eq!(poster(port, "/api/wda_maj_auto", json!({"actif": true})).await.0, 200);
    assert_eq!(banc.lire_config()["wda_maj_auto"], true);
}

#[tokio::test]
async fn api_raccourci_icloud() {
    let banc = Banc::nouveau("api-raccourci");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    assert_eq!(chef.resume()["raccourci_icloud"], Value::Null);
    let lien = "https://www.icloud.com/shortcuts/0123456789abcdef0123456789abcdef";
    assert_eq!(poster(port, "/api/raccourci_icloud", json!({"lien": lien})).await, (200, json!({"raccourci_icloud": lien})));
    assert_eq!(chef.resume()["raccourci_icloud"], lien);
    assert_eq!(banc.lire_config()["raccourci_icloud"], lien, "les sessions le lisent dans la config");
    for faux in ["https://example.com/x.shortcut", "https://www.icloud.com/shortcuts/abc", "data:,x"] {
        assert_eq!(poster(port, "/api/raccourci_icloud", json!({"lien": faux})).await.0, 400, "{faux}");
    }
    assert_eq!(poster(port, "/api/raccourci_icloud", json!({"lien": ""})).await.0, 200);
    assert!(banc.lire_config().get("raccourci_icloud").is_none());
    assert_eq!(chef.resume()["raccourci_icloud"], Value::Null);
}

#[tokio::test]
async fn api_wifi_garde_le_mot_de_passe_sans_le_montrer() {
    let banc = Banc::nouveau("api-wifi");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    assert_eq!(chef.resume()["wifi"], Value::Null);
    let (code, r) = poster(port, "/api/wifi", json!({"nom": " Maison ", "mdp": "secret-wifi-42"})).await;
    let maison = json!({"wifi": {"nom": "Maison", "mdp": true, "proxy": null, "proxys": {}}});
    assert_eq!((code, r), (200, maison.clone()));
    assert_eq!(chef.resume()["wifi"], maison["wifi"]);
    assert!(!chef.resume().to_string().contains("secret-wifi-42"), "le mot de passe ne sort jamais par l'API");
    assert_eq!(banc.lire_config()["wifi"], json!({"nom": "Maison", "mdp": "secret-wifi-42"}), "les sessions le lisent dans la config");
    // renvoyé sans mot de passe (l'app ne le connaît pas) : celui gardé reste
    assert_eq!(poster(port, "/api/wifi", json!({"nom": "Maison"})).await.1, maison);
    assert_eq!(banc.lire_config()["wifi"]["mdp"], "secret-wifi-42");
    for faux in [json!({"nom": "x", "mdp": "court"}), json!({"nom": "y".repeat(33), "mdp": ""})] {
        assert_eq!(poster(port, "/api/wifi", faux.clone()).await.0, 400, "{faux}");
    }
    assert_eq!(poster(port, "/api/wifi", json!({"nom": "Ouvert"})).await.1["wifi"]["mdp"], false);
    assert_eq!(poster(port, "/api/wifi", json!({"nom": ""})).await.0, 200);
    assert!(banc.lire_config().get("wifi").is_none());
    assert_eq!(chef.resume()["wifi"], Value::Null);
}

#[tokio::test]
async fn api_video_par_telephone_et_pour_tous() {
    let banc = Banc::nouveau("api-video");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02"}]}));
    let port = api(&chef).await;
    assert_eq!(poster(port, "/api/video", json!({"tel": "01", "mode": "hevc"})).await.0, 400);
    assert_eq!(poster(port, "/api/video", json!({"tel": "03", "mode": "wda"})).await.0, 404);
    let (code, v) = poster(port, "/api/video", json!({"tel": "01", "mode": "captures"})).await;
    assert_eq!((code, v["video"].clone(), v["video_choisie"].clone()), (200, json!("captures"), json!(true)));
    assert_eq!(banc.lire_config()["telephones"][0]["video"], "captures");
    let (_, v) = poster(port, "/api/video", json!({"tel": "01", "mode": ""})).await;
    assert_eq!((v["video"].clone(), v["video_choisie"].clone()), (json!("coredevice"), json!(false)), "vide : celui de la ferme");
    assert!(banc.lire_config()["telephones"][0].get("video").is_none());

    assert_eq!(poster(port, "/api/video_tous", json!({"mode": "quicktime"})).await, (200, json!({"relances": 0})), "rien d'ouvert : rien à relancer");
    let config = banc.lire_config();
    assert!(config["telephones"].as_array().unwrap().iter().all(|l| l["video"] == "quicktime"));
    assert!(chef.resume()["telephones"].as_array().unwrap().iter().all(|t| t["video"] == "quicktime"));
}

#[tokio::test]
async fn api_renommer() {
    let banc = Banc::nouveau("api-renommer");
    let chef = banc.chef(json!({"url": "http://{hote}:{port}/{nom}?jeton={jeton}",
        "telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02"}]}));
    let port = api(&chef).await;
    let (code, v) = poster(port, "/api/renommer", json!({"tel": "01", "nom": "  Atelier 1  "})).await;
    assert_eq!((code, v["nom"].clone()), (200, json!("Atelier 1")));
    assert_eq!(banc.lire_config()["telephones"][0]["nom"], "Atelier 1");
    assert!(chef.trouver("Atelier 1").is_some() && chef.trouver("01").is_none());

    for (nom, raison) in [("02", "déjà pris"), ("   ", "vide"), (&*"x".repeat(41), "trop long"), ("a\nb", "invalide")] {
        let (code, v) = poster(port, "/api/renommer", json!({"tel": "Atelier 1", "nom": nom})).await;
        assert_eq!(code, 400, "{raison}");
        assert!(v["erreur"].as_str().unwrap().contains(raison), "{v}");
    }
    assert_eq!(poster(port, "/api/renommer", json!({"tel": "inconnu", "nom": "x"})).await.0, 404);
    assert_eq!(banc.lire_config()["telephones"][0]["nom"], "Atelier 1");
}

#[tokio::test]
async fn api_adopter_ou_ignorer_un_nouvel_iphone() {
    let banc = Banc::nouveau("api-adopter");
    let chef = banc.chef(json!({"adopter_nouveaux": "demander", "ignorer": ["DEJA"]}));
    let port = api(&chef).await;
    let attend = |udid: &str| {
        chef.adoptions.lock().unwrap().insert(cle_de(udid), json!({"texte": "attend ton accord", "accord": false, "udid": udid}));
    };
    attend("00008110-000D1B2C3D4E5F63");
    assert!(chef.resume()["nouveaux"].get("00008110000D1B2C3D4E5F63").is_some());
    assert_eq!(poster(port, "/api/adopter", json!({"udid": "00008110-000D1B2C3D4E5F63"})).await, (200, json!({"ok": true})));
    assert!(chef.acceptes.lock().unwrap().contains("00008110000D1B2C3D4E5F63"));
    assert!(chef.adoptions.lock().unwrap().is_empty(), "repris au prochain passage, cette fois accepté");

    attend("00008110-000E1B2C3D4E5F64");
    assert_eq!(poster(port, "/api/ignorer", json!({"udid": "00008110-000E1B2C3D4E5F64"})).await.0, 200);
    attend("00008110000e1b2c3d4e5f64");
    assert_eq!(poster(port, "/api/ignorer", json!({"udid": "00008110000e1b2c3d4e5f64"})).await.0, 200);
    assert_eq!(banc.lire_config()["ignorer"], json!(["DEJA", "00008110-000E1B2C3D4E5F64"]), "ajouté une seule fois");
    assert!(chef.ignorer.lock().unwrap().contains("00008110000E1B2C3D4E5F64"));
}

/// Le JSON de /api/ferme a la forme que l'app lit (essais/donnees/api-ferme.json, aussi utilisé par les essais
/// de l'interface) : mêmes clés, mêmes types.
#[tokio::test]
async fn api_ferme_forme_attendue_par_l_app() {
    let modele: Value = serde_json::from_str(include_str!("../../../essais/donnees/api-ferme.json")).unwrap();
    let banc = Banc::nouveau("api-forme");
    let chef = banc.chef(json!({"options": ["--video", "wda", "--h264", "--ips", "60"],
        "telephones": [{"udid": "00008101-000A1B2C3D4E5F60", "nom": "iphone-01"}, {"udid": "B", "nom": "02"}]}));
    let t = tel(&chef, 0);
    t.regler("prêt", "");
    t.etat.lock().unwrap().pid = Some(4242);
    *t.mesures.lock().unwrap() = modele["telephones"][0]["mesures"].clone();
    *t.dernier_test.lock().unwrap() = modele["telephones"][2]["dernier_test"].clone();
    chef.noter("iphone-01", "prêt", "en 12 s");
    chef.adoptions.lock().unwrap().insert("X".into(), json!({}));
    chef.attente_apple.lock().unwrap().insert("Y".into(), json!({}));
    chef.histoire("Z", "z", "02", "détecté");
    let port = api(&chef).await;
    let (code, ferme) = appeler(port, "GET", &format!("/api/ferme?jeton={JETON_API_URL}"), None).await;
    assert_eq!(code, 200);

    fn type_de(v: &Value) -> &'static str {
        match v {
            Value::Null => "null",
            Value::Bool(_) => "booléen",
            Value::Number(_) => "nombre",
            Value::String(_) => "texte",
            Value::Array(_) => "liste",
            Value::Object(_) => "objet",
        }
    }
    fn memes_cles(ou: &str, attendu: &Value, recu: &Value) {
        let a: HashSet<&String> = attendu.as_object().unwrap().keys().collect();
        let r: HashSet<&String> = recu.as_object().unwrap().keys().collect();
        assert_eq!(a, r, "{ou} : clés différentes (mettre à jour essais/donnees/api-ferme.json et l'app)");
        for k in a {
            let (ta, tr) = (type_de(&attendu[k]), type_de(&recu[k]));
            assert!(ta == tr || ta == "null" || tr == "null", "{ou}.{k} : {ta} attendu, {tr} reçu");
        }
    }
    memes_cles("ferme", &modele, &ferme);
    memes_cles("telephones[]", &modele["telephones"][0], &ferme["telephones"][0]);
    memes_cles("reglages_video", &modele["reglages_video"], &ferme["reglages_video"]);
    memes_cles("journal[]", &modele["journal"][0], &ferme["journal"][0]);
    let (pret, autre) = (&ferme["telephones"][0], &ferme["telephones"][1]);
    assert_eq!(pret["url"], format!("http://127.0.0.1:8750/?jeton={}", t.jeton), "adresse seulement quand prêt");
    assert_eq!(autre["url"], Value::Null);
    assert_eq!((pret["etat"].clone(), autre["etat"].clone()), (json!("prêt"), json!("fermé")));
    assert_eq!(ferme["reglages_video"]["h264"], true);
    assert_eq!(ferme["code"], true, "code enregistré (jamais son contenu)");
    assert!(!ferme.to_string().contains("135790"), "le code des iPhones ne sort jamais par l'API");
    assert_eq!(ferme["systeme"], std::env::consts::OS);
    assert!(ferme["machine"]["coeurs"].as_u64().unwrap() >= 1);
}

#[test]
fn adresse_de_la_session() {
    let banc = Banc::nouveau("url");
    let chef = banc.chef(json!({"url": "https://{hote}:{port}/{nom}/?jeton={jeton}&ip={ip}&n={numero}&u={udid}", "hote": "ferme.local",
        "ecoute": "0.0.0.0", "telephones": [{"udid": "A", "nom": "01", "ip": "10.0.0.5", "numero": 7, "jeton": "jj"}]}));
    let t = tel(&chef, 0);
    assert_eq!(t.url(&chef), "https://ferme.local:8750/01/?jeton=jj&ip=10.0.0.5&n=7&u=A");
    let r = t.resume(&chef);
    assert_eq!((r["url"].clone(), r["regardee"].clone()), (Value::Null, json!(false)));
    t.etat.lock().unwrap().regardee = true;
    t.regler("prêt", "");
    let r = t.resume(&chef);
    assert_eq!((r["url"].as_str().is_some(), r["regardee"].clone()), (true, json!(true)));
}

// ---------------------------------------------------------------------------------------------------------
// Journal d'une session

fn journal(t: &Telephone, texte: &str) {
    std::fs::create_dir_all(t.journal.parent().unwrap()).unwrap();
    std::fs::write(&t.journal, texte).unwrap();
}

#[test]
fn etape_du_demarrage_lue_dans_le_journal() {
    let banc = Banc::nouveau("etape");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "Mon iPhone/01"}]}));
    let t = tel(&chef, 0);
    assert!(t.journal.ends_with("journaux/Mon_iPhone_01.log"), "nom de fichier sans caractère gênant : {:?}", t.journal);
    assert_eq!(t.etape_demarrage(), (1, "lance la session"));
    let ancienne = "===== 2026-12-10 08:00:00 démarrage (relance 0) =====\nLancement de WDA\niPhone : vidéo wda\nOuvert au réseau\n";
    for (texte, attendu) in [
        ("", 1),
        ("doigt HID branché\n", 2),
        ("doigt HID branché\nLancement de WDA (port 8100)\n", 3),
        ("Lancement de WDA\niPhone : vidéo wda\n", 4),
        ("[x] attend le code tapé à la main : repart dès qu'iOS accepte\n", 1),
        ("[x] attend le code tapé à la main : …\n[x] code tapé, iOS accepte (après 3 s)\n[x] lancement de WDA : x\n", 3),
        ("[x] attend le code tapé à la main : …\n[x] code tapé, iOS accepte (après 3 s)\n[x] doigt HID pas prêt\n[x] attend le code tapé à la main : …\n", 1),
    ] {
        journal(&t, &format!("{ancienne}\n===== 2026-12-10 09:00:00 démarrage (relance 1) =====\n{texte}"));
        assert_eq!(t.etape_demarrage().0, attendu, "seule la dernière session compte : {texte:?}");
    }
}

#[test]
fn derniere_ligne_parlante() {
    use std::os::unix::process::ExitStatusExt;
    let banc = Banc::nouveau("derniere");
    let chef = banc.chef(json!({"telephones": [{"udid": "A"}]}));
    let t = tel(&chef, 0);
    let code = |c: i32| Some(std::process::ExitStatus::from_raw(c << 8));
    assert_eq!(t.derniere_ligne(code(2)), "code 2", "pas de journal");
    assert_eq!(t.derniere_ligne(Some(std::process::ExitStatus::from_raw(9))), "tuée (signal 9)");
    journal(&t, "===== démarrage =====\nWDA absent : installe-le\n  Traceback (indenté)\nhttp://127.0.0.1:8750/?jeton=abc\niPhone : vidéo\n\n");
    assert_eq!(t.derniere_ligne(code(1)), "WDA absent : installe-le");
    journal(&t, "échec de la connexion avec jeton=abcdef123\n");
    assert_eq!(t.derniere_ligne(code(1)), "échec de la connexion avec jeton …");
    journal(&t, &"é".repeat(5000));
    assert_eq!(t.derniere_ligne(code(1)).chars().count(), 200, "200 caractères au plus, même coupé au milieu d'un caractère");
    journal(&t, "session Rust\nError: WDA (x) n'a pas démarré\n\nCaused by:\n    0: gardien arrêté\n    1: iOS a refusé de lancer l'app\n");
    assert_eq!(t.derniere_ligne(code(1)), "WDA (x) n'a pas démarré : iOS a refusé de lancer l'app", "erreur anyhow : message + dernière cause");
    journal(&t, "Error: échec\n\nCaused by:\n    connexion jeton=abc\n");
    assert_eq!(t.derniere_ligne(code(1)), "échec : connexion jeton …");
    journal(&t, "===== seulement l'en-tête =====\n");
    assert_eq!(t.derniere_ligne(None), "code ?");
}

// ---------------------------------------------------------------------------------------------------------
// HTTP minimal

async fn lire(brut: &'static [u8]) -> anyhow::Result<http::Requete> {
    let ecouteur = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = ecouteur.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut f = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        f.write_all(brut).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    });
    let (mut flux, _) = ecouteur.accept().await.unwrap();
    http::lire_requete(&mut flux).await
}

#[tokio::test]
async fn http_lecture_des_requetes() {
    let r = lire(b"GET /api/vignette?tel=Mon%20iPhone+2&jeton=a%2Bb%3D HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    assert_eq!((r.methode.as_str(), r.chemin.as_str(), r.tel.as_str(), r.jeton.as_str()), ("GET", "/api/vignette", "Mon iPhone 2", "a+b="));
    assert_eq!(r.corps, json!({}));
    let r = lire(b"POST /api/ouvrir HTTP/1.1\r\ncontent-LENGTH: 12\r\n\r\n{\"tel\":\"01\"}").await.unwrap();
    assert_eq!(r.corps, json!({"tel": "01"}));
    assert_eq!(r.jeton, "");
    assert!(lire(b"POST /api/ouvrir HTTP/1.1\r\nContent-Length: 5\r\n\r\n{\"tel").await.is_err(), "JSON coupé refusé");
}

#[test]
fn http_comparaison_des_jetons() {
    assert!(http::egaux("abc", "abc"));
    assert!(http::egaux("", ""));
    assert!(!http::egaux("abc", "abd"));
    assert!(!http::egaux("abc", "abcd"));
    assert!(!http::egaux("abc", ""));
}

// ---------------------------------------------------------------------------------------------------------
// Signature : iPhones absents du profil de WDA

#[test]
fn profil_iphones_absents() {
    let couverts = signature::cles_du_profil(&["00008101-000a1b2c3d4e5f60".into(), "00008120000C1B2C3D4E5F62".into()]);
    assert_eq!(couverts, HashSet::from(["00008101000A1B2C3D4E5F60".to_owned(), "00008120000C1B2C3D4E5F62".to_owned()]));
    let ferme = ["00008101000A1B2C3D4E5F60", "00008110000D1B2C3D4E5F63", "00008120000C1B2C3D4E5F62", "AAAA"];
    assert_eq!(signature::hors_profil(ferme, &couverts), HashSet::from(["00008110000D1B2C3D4E5F63".to_owned(), "AAAA".to_owned()]));
    assert!(signature::hors_profil(ferme, &HashSet::new()).len() == 4, "profil vide : tous absents");
    assert!(signature::reseau_coupe("Apple injoignable: error sending request for url (https://api.appstoreconnect.apple.com/v1/devices): client error (Connect): dns error: failed to lookup address information"));
    assert!(!signature::reseau_coupe("désactivé dans le compte Apple : réactive-le sur developer.apple.com"));
    assert!(signature::hors_profil([], &couverts).is_empty());
}

// ---------------------------------------------------------------------------------------------------------
// Adoption : nom et ports des nouveaux iPhones

#[test]
fn adoption_nom_libre() {
    let banc = Banc::nouveau("nom-libre");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "iPhone 4E5F63"}, {"udid": "B", "nom": "iPhone 4E5F63 2"}, {"udid": "C", "nom": "Atelier"}]}));
    assert_eq!(adoption::nom_libre(&chef, "", "00008110000D1B2C3D4E5F63"), "iPhone 4E5F63 3", "sans nom : fin de l'UDID, numéroté si pris");
    assert_eq!(adoption::nom_libre(&chef, "iPhone", "00008110000D1B2C3D4E5F63"), "iPhone 4E5F63 3");
    assert_eq!(adoption::nom_libre(&chef, "Atelier", "X"), "Atelier 2");
    assert_eq!(adoption::nom_libre(&chef, "Salon", "X"), "Salon");
}

#[test]
fn adoption_ports_a_la_suite() {
    // Ports sous les plages éphémères (macOS 49152+, Linux 32768+), libres en pratique ; la fonction saute de
    // toute façon ceux qui sont pris sur la machine.
    let banc = Banc::nouveau("ports");
    let chef = banc.chef(json!({"telephones": [
        {"udid": "A", "port": 21010, "options": ["--port-wda", "21110", "--port-video", "21210"]},
        {"udid": "B", "port": 21020, "options": ["--port-wda", "21111", "--port-video", "21211"]},
    ]}));
    let (port, wda, video) = adoption::ports_libres(&chef);
    assert!(port >= 21030 && (port - 21030) % 10 == 0, "même écart que la ferme : {port}");
    assert!(wda >= 21112 && video >= 21212, "{wda} {video}");
    if let Ok(pris) = std::net::TcpListener::bind(("0.0.0.0", port)) {
        let (suivant, _, _) = adoption::ports_libres(&chef);
        assert!(suivant > port, "port déjà pris sur la machine : sauté");
        drop(pris);
    }
}

// ---------------------------------------------------------------------------------------------------------
// Corrections (défauts trouvés par ces essais)

/// « repos » ou « ecart » négatif dans ferme.json : la ferme ne démarrait pas (Duration négative, panique).
#[test]
fn correction_delais_negatifs_dans_ferme_json() {
    let banc = Banc::nouveau("negatifs");
    let chef = banc.chef(json!({"repos": -5, "ecart": -1}));
    assert_eq!(*chef.repos.lock().unwrap(), Duration::ZERO);
    assert_eq!(chef.ecart, Duration::ZERO);
}

/// Après des heures de clignotement, 2^(niveau-1) débordait (panique en mode debug).
#[test]
fn correction_clignotement_sans_debordement() {
    let banc = Banc::nouveau("debordement");
    let chef = banc.chef(json!({"telephones": [{"udid": "A"}]}));
    let t = tel(&chef, 0);
    let mut e = t.etat.lock().unwrap();
    e.niveau_clignote = 80;
    let debut = Instant::now();
    let mut derniere = 0;
    for i in 0..6 {
        let t = debut + Duration::from_secs(i);
        e.lance_a = t;
        e.echecs = 0;
        derniere = e.compter_echec("rapide", t);
    }
    assert_eq!(derniere, 60);
}

/// « duree » ou « attendre » négatif : Duration::from_secs_f64 paniquait, la requête restait sans réponse.
#[tokio::test]
async fn correction_durees_negatives_de_l_api() {
    let banc = Banc::nouveau("api-negatifs");
    let s = fausse_session(|_| json!({"etat": "ok"})).await;
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01", "port": s.port}]}));
    let port = api(&chef).await;
    let debut = Instant::now();
    assert_eq!(poster(port, "/api/ouvrir", json!({"tel": "01", "attendre": -1})).await.0, 200);
    assert!(debut.elapsed() < Duration::from_secs(2), "délai nul : rend la main tout de suite");
    tel(&chef, 0).regler("prêt", "");
    assert_eq!(poster(port, "/api/deverrouiller", json!({"tel": "01", "duree": -5})).await.0, 200);
    assert_eq!(s.boutons(), [DEVERROUILLER]);
}

/// Un « % » suivi d'octets non ASCII dans l'adresse coupait une chaîne au milieu d'un caractère (panique avant
/// même la vérification du jeton) ; « %+1 » passait pour un code.
#[tokio::test]
async fn correction_adresse_mal_codee() {
    let r = lire("GET /?jeton=%aé%C3%A9 HTTP/1.1\r\n\r\n".as_bytes()).await.unwrap();
    assert_eq!(r.jeton, "%aéé", "gardé tel quel, sans plantage");
    let r = lire(b"GET /?jeton=%+1x%zz%4 HTTP/1.1\r\n\r\n").await.unwrap();
    assert_eq!(r.jeton, "% 1x%zz%4", "« + » reste une espace, « % » sans code reste « % »");
    let banc = Banc::nouveau("api-mal-codee");
    let chef = banc.chef(json!({}));
    let port = api(&chef).await;
    assert_eq!(appeler(port, "GET", "/api/ferme?jeton=%aé", None).await.0, 403);
}

/// Après « renommer », l'adresse de la session gardait l'ancien nom ({nom} pris dans la ligne de ferme.json
/// lue au démarrage).
#[tokio::test]
async fn correction_adresse_suit_le_nouveau_nom() {
    let banc = Banc::nouveau("url-nom");
    let chef = banc.chef(json!({"url": "http://{hote}:{port}/{nom}?jeton={jeton}", "telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    assert_eq!(poster(port, "/api/renommer", json!({"tel": "01", "nom": "Atelier 1"})).await.0, 200);
    let t = tel(&chef, 0);
    assert_eq!(t.url(&chef), format!("http://127.0.0.1:8750/Atelier 1?jeton={}", t.jeton));
}

#[tokio::test]
async fn api_retirer_un_telephone() {
    let banc = Banc::nouveau("api-retirer");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02"}]}));
    let port = api(&chef).await;
    assert_eq!(poster(port, "/api/retirer", json!({"tel": "inconnu"})).await.0, 404);
    assert_eq!(poster(port, "/api/retirer", json!({"tel": "01"})).await, (200, json!({"ok": true})));
    let config: Value = serde_json::from_slice(&std::fs::read(&chef.reglages.config).unwrap()).unwrap();
    let lignes = config["telephones"].as_array().unwrap();
    assert_eq!(lignes.len(), 1);
    assert_eq!(lignes[0]["nom"], "02");
    assert_eq!(lignes[0]["port"], 8760, "le port par défaut de 02 est figé : il ne glisse pas à la place de 01");
    let (_, ferme) = appeler(port, "GET", &format!("/api/ferme?jeton={JETON_API_URL}"), None).await;
    assert_eq!(ferme["telephones"].as_array().map(Vec::len), Some(1));
    assert!(chef.trouver("01").is_none());
}

/// Port de ferme.json pris par un autre programme : la session part sur le premier libre au-dessus (hors des
/// ports des autres iPhones), la ferme le dit, et y revient dès qu'il se libère.
#[tokio::test]
async fn port_pris_session_sur_un_autre() {
    let banc = Banc::nouveau("port-pris");
    let occupe = std::net::TcpListener::bind(("0.0.0.0", 0)).unwrap();
    let p = occupe.local_addr().unwrap().port();
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01", "port": p}, {"udid": "B", "nom": "02", "port": p + 1}]}));
    let t = chef.trouver("01").unwrap();
    let message = t.choisir_port(&chef).await.expect("le changement de port est dit");
    assert!(message.contains(&format!("port {p} déjà pris")), "{message}");
    assert_ne!(t.port(), p);
    assert_ne!(t.port(), p + 1, "pas le port d'un autre iPhone");
    assert_eq!(t.port_voulu, p, "ferme.json n'est pas touché");
    assert!(t.arguments(&chef).windows(2).any(|w| w[0] == "--port" && w[1] == t.port().to_string()));
    assert_eq!(t.resume(&chef)["port"], t.port());
    assert_eq!(t.resume(&chef)["port_voulu"], p);
    drop(occupe);
    assert_eq!(t.choisir_port(&chef).await.as_deref(), Some(format!("port {p} de nouveau libre : session dessus").as_str()));
    assert_eq!(t.port(), p);
    assert_eq!(t.choisir_port(&chef).await, None, "rien à dire quand rien ne change");
}

/// « https » : les adresses des sessions et du site passent en https sur port + écart (Tailscale Serve).
#[tokio::test]
async fn adresses_https() {
    let banc = Banc::nouveau("https");
    let chef = banc.chef(json!({"https": true, "hote": "m.ts.net", "telephones": [{"udid": "A", "nom": "01", "port": 8701}]}));
    let t = chef.trouver("01").unwrap();
    assert!(t.url(&chef).starts_with("https://m.ts.net:9701/?jeton="), "{}", t.url(&chef));
    assert_eq!(chef.site.as_deref(), Some(format!("https://m.ts.net:{}/app/", chef.reglages.port_api + 1000).as_str()));
    let sans = Banc::nouveau("sans-https").chef(json!({"hote": "m", "telephones": [{"udid": "A", "nom": "01", "port": 8701}]}));
    assert!(sans.trouver("01").unwrap().url(&sans).starts_with("http://m:8701/"));
}

#[test]
fn coredevice_remplace_avant_ios_27() {
    let banc = Banc::nouveau("coredevice-ios");
    let chef = banc.chef(json!({"video": "coredevice", "telephones": [{"udid": "A", "nom": "01"}, {"udid": "B", "nom": "02"}, {"udid": "C", "nom": "03"}]}));
    *tel(&chef, 0).mesures.lock().unwrap() = json!({"ios": "18.7.12"});
    *tel(&chef, 1).mesures.lock().unwrap() = json!({"ios": "27.2.1"});
    assert_eq!(video_retenue(&tel(&chef, 0).arguments(&chef)), "captures", "iOS 18 sans WDA signé : captures");
    assert_eq!(tel(&chef, 0).resume(&chef)["video"], "captures", "l'app voit le mode vraiment lancé");
    assert_eq!(video_retenue(&tel(&chef, 1).arguments(&chef)), "coredevice");
    assert_eq!(video_retenue(&tel(&chef, 2).arguments(&chef)), "coredevice", "version pas encore relevée : on essaie");
    // iOS 26 : le service d'affichage existe, sans vidéo (iPhone 12 mini en 26.6)
    *tel(&chef, 2).mesures.lock().unwrap() = json!({"ios": "26.6.1"});
    assert_eq!(video_retenue(&tel(&chef, 2).arguments(&chef)), "captures");
    // essayé sans flux : captures, jusqu'à ce qu'il soit débranché (mise à jour d'iOS)
    tel(&chef, 1).sans_flux_coredevice.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(video_retenue(&tel(&chef, 1).arguments(&chef)), "captures");
    // iOS 27 sait filmer : le flux lui est redemandé ; jamais à un iOS plus ancien, ni tant que rien n'a échoué
    assert!(tel(&chef, 1).flux_a_reessayer());
    tel(&chef, 0).sans_flux_coredevice.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(!tel(&chef, 0).flux_a_reessayer());
    assert!(!tel(&chef, 2).flux_a_reessayer());
}

/// Un jeton passé à `scx session` ne commence jamais par « - » : clap le prendrait pour une option (vu le 10/12/2026 :
/// « unexpected argument '-f' found »).
#[test]
fn jeton_sans_tiret_en_tete() {
    for _ in 0..5000 {
        let j = crate::jeton_aleatoire();
        assert!(!j.starts_with(['-', '_']), "{j}");
        assert_eq!(j.len(), 12);
    }
}

#[test]
fn appairage_manquant_pas_une_panne() {
    assert!(crate::pas_appaire("arrêtée au démarrage : tunnel CoreDevice : unexpected response from device: missing PairRecordData in pair record response"));
    assert!(!crate::pas_appaire("arrêtée au démarrage : WDA absent"));
    assert!(crate::attend_le_code("arrêtée au démarrage : Error: iPhone revenu : déverrouille-le une fois à la main pour que la session reparte"));
    assert!(!crate::attend_le_code("arrêtée au démarrage : WDA absent"));
}

#[tokio::test]
async fn api_proxy_du_wifi_serveur_et_iphone() {
    let banc = Banc::nouveau("api-proxy");
    let chef = banc.chef(json!({"telephones": [{"udid": "A", "nom": "01"}]}));
    let port = api(&chef).await;
    // pas de Wi-Fi : pas de proxy
    assert_eq!(poster(port, "/api/wifi_proxy", json!({"proxy": {"hote": "10.0.0.2", "port": 3128}})).await.0, 400);
    poster(port, "/api/wifi", json!({"nom": "Maison", "mdp": "secret-wifi-42"})).await;
    let (code, r) = poster(port, "/api/wifi_proxy", json!({"proxy": {"hote": "10.0.0.2", "port": 3128, "utilisateur": "u", "mdp": "secret-proxy"}})).await;
    assert_eq!(code, 200);
    assert_eq!(r["wifi"]["proxy"], json!({"hote": "10.0.0.2", "port": 3128, "utilisateur": "u", "mdp": true}));
    assert!(!chef.resume().to_string().contains("secret-proxy"), "le mot de passe du proxy ne sort jamais");
    // renvoyé sans mot de passe, même hôte et même identifiant : gardé
    poster(port, "/api/wifi_proxy", json!({"proxy": {"hote": "10.0.0.2", "port": 3129, "utilisateur": "u"}})).await;
    assert_eq!(banc.lire_config()["wifi"]["proxy"]["mdp"], "secret-proxy");
    // un iPhone à part, puis sans proxy
    poster(port, "/api/wifi_proxy", json!({"udid": "A", "proxy": {"pac": "http://exemple/p.pac"}})).await;
    assert_eq!(chef.resume()["wifi"]["proxys"]["A"], json!({"pac": "http://exemple/p.pac"}));
    poster(port, "/api/wifi_proxy", json!({"udid": "A", "proxy": {"aucun": true}})).await;
    assert_eq!(banc.lire_config()["wifi"]["proxys"]["A"], json!({"aucun": true}));
    // le Wi-Fi renvoyé garde le proxy
    poster(port, "/api/wifi", json!({"nom": "Maison"})).await;
    assert_eq!(banc.lire_config()["wifi"]["proxy"]["hote"], "10.0.0.2");
    for faux in [json!({"hote": "a b", "port": 80}), json!({"hote": "http://x", "port": 80}), json!({"hote": "x", "port": 0}), json!({"pac": "ftp://x"})] {
        assert_eq!(poster(port, "/api/wifi_proxy", json!({"proxy": faux})).await.0, 400, "{faux}");
    }
    poster(port, "/api/wifi_proxy", json!({"proxy": null})).await;
    assert!(banc.lire_config()["wifi"].get("proxy").is_none());
}

#[test]
fn sessions_d_une_ferme_d_avant_reconnues_a_leur_jeton() {
    let ps = "\
    1     1 /sbin/init
  500   500 /home/u/scx ferme /home/u/ios-ferme/ferme.json --port 8700
  610   610 /home/u/scx session -u AAA --sans-fenetre --ecoute 127.0.0.1 --port 8701 --jeton=jA --video wda
  611   610 /home/u/scx session -u AAA --sans-fenetre --port 8701 --jeton=jA
  620   620 /home/u/scx wda-garde -u AAA --bundle com.x.xctrunner
  630   630 /usr/bin/python3 ios_scrcpy.py -u BBB --port 8702 --jeton=jB
  640   640 /home/u/scx session -u CCC --port 8703 --jeton=jAutre
  650   650 /home/u/scx session -u DDD --port 8704 --jeton=jA2
";
    let jetons = vec![("A".to_owned(), "jA".to_owned()), ("B".to_owned(), "jB".to_owned()), ("vide".to_owned(), String::new())];
    let restes = sessions_orphelines(ps, &jetons, 500);
    // les deux processus de la session de A (même groupe), celle de B ; jamais le gardien de WDA, ni la ferme,
    // ni une session au jeton inconnu ou qui ne fait que commencer pareil
    assert_eq!(restes, vec![("A".into(), 610, 610), ("A".into(), 611, 610), ("B".into(), 630, 630)]);
    assert!(sessions_orphelines(ps, &jetons, 610).iter().all(|(_, pid, _)| *pid != 610), "jamais la ferme elle-même");
}

/// Le proxy du tunnel : vérifié, gardé même si l'iPhone est débranché, jamais montré avec son mot de passe ; retirer se
/// demande en clair, et le proxy 4G ne s'ouvre pas à côté.
#[tokio::test]
async fn api_tunnel() {
    let banc = Banc::nouveau("tunnel");
    let chef = banc.chef(json!({"telephones": [{"nom": "01", "udid": "00008101-000A1B2C3D4E5F60", "port": 21000}]}));
    let port = api(&chef).await;
    let garde = || serde_json::from_slice::<Value>(&std::fs::read(banc.config()).unwrap()).unwrap()["telephones"][0]["tunnel"].clone();
    let envoyer = async |c: Value| poster(port, "/api/tunnel", c).await;
    assert_eq!(envoyer(json!({"tel": "inconnu"})).await.0, 404);
    assert_eq!(envoyer(json!({"tel": "01"})).await, (200, json!({"tunnel": null})));
    // code à distance : jamais hors du réseau local
    assert_eq!(poster(port, "/api/code_distance", json!({"tel": "inconnu", "adresse": "192.168.1.2"})).await.0, 404);
    for faux in ["", "8.8.8.8", "exemple.fr"] {
        assert_eq!(poster(port, "/api/code_distance", json!({"tel": "01", "adresse": faux})).await.0, 400);
    }
    for faux in [json!(null), json!({"hote": "http://a", "port": 1}), json!({"hote": "a", "port": 0})] {
        assert_eq!(envoyer(json!({"tel": "01", "proxy": faux})).await.0, 400);
    }
    assert_eq!(envoyer(json!({"tel": "01", "verifier": true})).await.0, 400);
    assert!(garde().is_null());

    let (code, v) = envoyer(json!({"tel": "01", "proxy": {"hote": "203.0.113.5", "port": 8080, "utilisateur": "u", "mdp": "tres-secret"}})).await;
    let e = &v["tunnel"];
    assert_eq!((code, &e["hote"], &e["actif"], &e["ip"]), (200, &json!("203.0.113.5"), &json!(false), &Value::Null), "{v}");
    assert_ne!(e["erreur"], json!(""), "iPhone débranché : dit");
    assert_eq!((&e["pose"], &garde()["pose"]), (&json!(false), &json!(false)), "pas encore sur l'iPhone, même après un redémarrage de la ferme");
    let jeton = garde()["jeton"].as_str().unwrap().to_owned();
    assert!(garde()["proxy"]["mdp"] == json!("tres-secret") && jeton.len() >= 12);
    let public = chef.resume()["telephones"][0]["tunnel"].to_string();
    assert!(!v.to_string().contains("tres-secret") && !public.contains("tres-secret") && !public.contains(&jeton), "{public}");

    // sans mot de passe : l'ancien reste pour ce proxy, jamais pour un autre
    envoyer(json!({"tel": "01", "proxy": {"hote": "203.0.113.5", "port": 8081, "utilisateur": "u"}})).await;
    assert_eq!((garde()["proxy"]["port"].clone(), garde()["proxy"]["mdp"].clone(), garde()["jeton"].clone()), (json!(8081), json!("tres-secret"), json!(jeton)));
    envoyer(json!({"tel": "01", "proxy": {"hote": "203.0.113.6", "port": 8081, "utilisateur": "u"}})).await;
    assert!(garde()["proxy"]["mdp"].is_null());

    assert_eq!(poster(port, "/api/proxy_4g", json!({"tel": "01", "actif": true})).await.0, 502);
    // l'iPhone n'est pas là : le tunnel y tourne peut-être encore, on ne l'oublie pas
    envoyer(json!({"tel": "01", "retirer": true})).await;
    assert!(!garde().is_null());
}

/// Le proxy 4G s'ouvre, se garde dans ferme.json, ne montre son mot de passe qu'à qui le demande, et se referme.
#[tokio::test]
async fn api_proxy_4g() {
    let banc = Banc::nouveau("proxy-4g");
    let libre = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    let chef = banc.chef(json!({"telephones": [{"nom": "01", "udid": "00008101-000A1B2C3D4E5F60", "port": libre - 2000}]}));
    let port = api(&chef).await;
    let garde = || serde_json::from_slice::<Value>(&std::fs::read(banc.config()).unwrap()).unwrap()["telephones"][0]["proxy_4g"].clone();
    assert_eq!(poster(port, "/api/proxy_4g", json!({"tel": "inconnu", "actif": true})).await.0, 404);
    assert_eq!(poster(port, "/api/proxy_4g", json!({"tel": "01"})).await, (200, json!({"proxy_4g": null})));
    let (code, v) = poster(port, "/api/proxy_4g", json!({"tel": "01", "actif": true})).await;
    assert_eq!((code, v["proxy_4g"]["port"].as_u64()), (200, Some(libre as u64)), "{v}");
    let mdp = v["proxy_4g"]["mdp"].as_str().unwrap().to_owned();
    assert!(mdp.len() >= 12 && garde()["mdp"] == json!(mdp));
    let public = chef.resume()["telephones"][0]["proxy_4g"].clone();
    assert!(public["port"] == json!(libre) && !public.to_string().contains(&mdp), "{public}");
    // sans mot de passe : refusé avant de toucher à l'iPhone
    let mut c = None;
    for _ in 0..50 {
        c = TcpStream::connect(("127.0.0.1", libre)).await.ok();
        if c.is_some() { break; }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut c = c.unwrap();
    c.write_all(b"CONNECT a.fr:443 HTTP/1.1\r\n\r\n").await.unwrap();
    let mut t = vec![0u8; 12];
    c.read_exact(&mut t).await.unwrap();
    assert_eq!(t, b"HTTP/1.1 407");
    assert_eq!(poster(port, "/api/proxy_4g", json!({"tel": "01", "actif": false})).await, (200, json!({"proxy_4g": null})));
    assert!(garde().is_null());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(TcpStream::connect(("127.0.0.1", libre)).await.is_err(), "le port est rendu");
}

//! Aide à distance, seulement si la personne l'a acceptée (fenêtre au lancement, réglable dans Paramètres › Général) :
//! les journaux de l'app et de la ferme de cet ordinateur sont envoyés au développeur, qui peut aussi demander une
//! liste fermée de vérifications (`ORDRES`). Sans accord, rien ne sort.
//!
//! - Seules les lignes écrites après l'accord partent, nettoyées avant (`nettoyer`) : ni jeton, ni mot de passe, ni
//!   code, ni e-mail, ni adresse web complète, ni identifiant entier d'iPhone, ni nom de session de l'ordinateur.
//! - Chaque envoi est chiffré ici pour la clé publique du développeur : le serveur de passage ne peut pas le lire.
//! - Un ordre n'est suivi que s'il est signé par le développeur, pour cette installation, récent et jamais vu.
//! - Aucune image d'écran, aucun fichier, aucune commande libre.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ring::{aead, agreement, digest, hkdf, rand::SecureRandom, signature};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SERVEUR: &str = "https://diag.nunosint.fr";
/// Clés publiques du développeur (diagnostic/diag.mjs cles) : X25519 pour chiffrer, Ed25519 pour ses ordres.
const CLE_CHIFFRE: &str = include_str!("../../../diagnostic/chiffre.pub");
const CLE_ORDRES: &str = include_str!("../../../diagnostic/ordres.pub");

/// Texte clair d'un envoi, au plus ; le reste part à l'envoi d'après.
const PAR_ENVOI: usize = 1_500_000;
const JOURNAL_MAX: u64 = 5_000_000;
/// Ordinaire : un passage toutes les 2 min. Quand le développeur regarde : toutes les 4 s.
const PAUSE: Duration = Duration::from_secs(120);
const PAUSE_DIRECT: Duration = Duration::from_secs(4);

/// Tout ce que le développeur peut demander. Rien d'autre n'est suivi.
const ORDRES: [&str; 6] = ["etat", "interface", "iphones", "version", "video", "relancer_session"];

#[derive(Serialize, Deserialize, Default, Clone)]
struct Fichier {
    /// « oui », « non », ou vide : jamais répondu
    #[serde(default)]
    choix: String,
    /// secret de cette installation : son numéro en est tiré, lui seul permet d'écrire et d'effacer sous ce numéro
    #[serde(default)]
    jeton: String,
    #[serde(default)]
    depuis: u64,
    #[serde(default)]
    dernier_ordre: u64,
    /// où en est l'envoi de chaque journal (octets)
    #[serde(default)]
    lus: HashMap<String, u64>,
}

static ETAT: LazyLock<Mutex<Fichier>> =
    LazyLock::new(|| Mutex::new(std::fs::read(chemin()).ok().and_then(|o| serde_json::from_slice(&o).ok()).unwrap_or_default()));
/// Ce que le développeur a demandé depuis l'ouverture de l'app, montré dans les Paramètres
static DEMANDES: LazyLock<Mutex<VecDeque<Value>>> = LazyLock::new(Default::default);
/// Dernier envoi : (heure, erreur)
static ENVOI: LazyLock<Mutex<(u64, String)>> = LazyLock::new(Default::default);
static REVEIL: LazyLock<tokio::sync::Notify> = LazyLock::new(Default::default);

fn dossier() -> PathBuf {
    crate::maison().join(".config/scx")
}
fn chemin() -> PathBuf {
    dossier().join("diagnostic.json")
}
fn maintenant() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
fn hex(o: &[u8]) -> String {
    o.iter().map(|b| format!("{b:02x}")).collect()
}
fn numero(jeton: &str) -> String {
    hex(digest::digest(&digest::SHA256, jeton.as_bytes()).as_ref())[..16].to_owned()
}
fn ecrire(f: &Fichier) {
    let _ = std::fs::create_dir_all(dossier());
    let tmp = chemin().with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec_pretty(f).unwrap_or_default()).is_ok() {
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600));
        let _ = std::fs::rename(tmp, chemin());
    }
}

// ------------------------------------------------------------ journal de l'app

/// Une ligne dans ~/.config/scx/app.log. Gardé sur l'ordinateur ; ne part que si l'aide à distance est acceptée.
pub fn noter(texte: &str) {
    static VERROU: Mutex<()> = Mutex::new(());
    let _g = VERROU.lock().unwrap_or_else(|e| e.into_inner());
    let c = dossier().join("app.log");
    let _ = std::fs::create_dir_all(dossier());
    if std::fs::metadata(&c).is_ok_and(|m| m.len() > JOURNAL_MAX) {
        let _ = std::fs::rename(&c, dossier().join("app.log.1"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&c) {
        #[cfg(unix)]
        let _ = f.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600));
        let _ = writeln!(f, "[{}] {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"), nettoyer(&texte.replace(['\n', '\r'], " ⏎ ")));
    }
}

/// Début de `main` : la version, le système, et les plantages du programme écrits dans le journal.
pub fn ouvrir_journal() {
    noter(&format!("=== ios-scrcpy {} · {} {} ===", env!("CARGO_PKG_VERSION"), std::env::consts::OS, std::env::consts::ARCH));
    let avant = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        noter(&format!("PLANTAGE : {p}"));
        avant(p);
    }));
}

// ------------------------------------------------------------ nettoyage

/// Retire d'une ligne ce qui n'a pas à sortir de l'ordinateur.
pub fn nettoyer(ligne: &str) -> String {
    let mut l = ligne.to_owned();
    let maison = crate::maison().to_string_lossy().into_owned();
    if maison.len() > 3 {
        l = l.replace(&maison, "~").replace(&maison.replace('\\', "\\\\"), "~");
    }
    masquer_mots(&masquer_wifi(&masquer_secrets(&masquer_adresses(&l))))
}

/// « https://site/chemin?… » → « https://site/… » ; les pages de cet ordinateur gardent leur chemin, sans la requête.
fn masquer_adresses(l: &str) -> String {
    let mut sortie = String::with_capacity(l.len());
    let mut reste = l;
    while let Some(i) = ["https://", "http://"].iter().filter_map(|s| reste.find(s)).min() {
        let debut = i + reste[i..].find("//").unwrap() + 2;
        let fin = debut + reste[debut..].find(|c: char| c.is_whitespace() || "\"'<>)»,".contains(c)).unwrap_or(reste.len() - debut);
        let adresse = &reste[debut..fin];
        let hote = &adresse[..adresse.find(['/', '?', '#']).unwrap_or(adresse.len())];
        // « utilisateur:motdepasse@hôte »
        let hote_seul = hote.rsplit('@').next().unwrap_or(hote);
        sortie.push_str(&reste[..debut]);
        sortie.push_str(hote_seul);
        if hote_seul.starts_with("127.0.0.1") || hote_seul.starts_with("localhost") {
            sortie.push_str(adresse[hote.len()..].split(['?', '#']).next().unwrap_or(""));
        } else if adresse.len() > hote.len() + 1 {
            sortie.push_str("/…");
        }
        reste = &reste[fin..];
    }
    sortie + reste
}

/// La valeur qui suit « jeton= », « "mdp": " »… ; après « code », seulement une suite de chiffres (« HTTP 403 » reste).
fn masquer_secrets(l: &str) -> String {
    const CLES: [&str; 10] = ["bearer", "jeton", "token", "mot_de_passe", "mdp", "password", "passwd", "secret", "authorization", "texte\""];
    let mut sortie = l.to_owned();
    for cle in CLES.iter().chain(["code"].iter()) {
        let mut depart = 0;
        loop {
            // minuscules ASCII : mêmes positions d'octets que le texte d'origine
            let Some(i) = sortie[depart..].to_ascii_lowercase().find(cle).map(|i| i + depart + cle.len()) else { break };
            depart = i;
            let suite = &sortie[i..];
            let ecart: usize = suite.chars().take_while(|c| " \"':=\\".contains(*c)).map(char::len_utf8).sum();
            let signe = suite[..ecart].contains([':', '=']) || (*cle == "bearer" && ecart > 0);
            let entre_guillemets = suite[..ecart].ends_with('"');
            let valeur = &suite[ecart..];
            let fin = if entre_guillemets { valeur.find('"') } else { valeur.find(|c: char| c.is_whitespace() || "&\"',;})".contains(c)) }.unwrap_or(valeur.len());
            let secret = if *cle == "code" {
                (4..=12).contains(&fin) && valeur[..fin].bytes().all(|b| b.is_ascii_digit())
            } else {
                signe && fin > 0
            };
            if secret {
                sortie.replace_range(i + ecart..i + ecart + fin, "…");
                depart = i + ecart + "…".len();
            }
        }
    }
    sortie
}

/// Le nom des réseaux Wi-Fi, cité entre guillemets dans les lignes qui en parlent
fn masquer_wifi(l: &str) -> String {
    let bas = l.to_lowercase();
    if !["wifi", "wi-fi", "ssid"].iter().any(|m| bas.contains(m)) {
        return l.to_owned();
    }
    let mut sortie = String::new();
    let mut reste = l;
    while let Some(i) = reste.find('«') {
        let Some(f) = reste[i..].find('»') else { break };
        sortie.push_str(&reste[..i]);
        sortie.push_str("« … »");
        reste = &reste[i + f + '»'.len_utf8()..];
    }
    sortie + reste
}

/// Mot à mot : e-mails, et longues suites hexadécimales (identifiants d'iPhone, clés), dont il reste la fin.
fn masquer_mots(l: &str) -> String {
    let mut sortie = String::with_capacity(l.len());
    let mut mot = String::new();
    let vider = |mot: &mut String, sortie: &mut String| {
        let utile = mot.trim_end_matches(['.', '-']);
        if utile.split_once('@').is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && d.bytes().any(|b| b.is_ascii_alphabetic())) {
            sortie.push_str("…@…");
        } else if utile.len() >= 20 && utile.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') && utile.bytes().any(|b| b.is_ascii_digit()) {
            sortie.push('…');
            sortie.push_str(&utile[utile.len() - 6..]);
        } else {
            sortie.push_str(mot);
        }
        mot.clear();
    };
    for c in l.chars() {
        if c.is_ascii_alphanumeric() || "@.-+_%".contains(c) {
            mot.push(c);
        } else {
            vider(&mut mot, &mut sortie);
            sortie.push(c);
        }
    }
    vider(&mut mot, &mut sortie);
    sortie
}

/// L'état de la ferme sans ses secrets : clés sensibles vidées, textes nettoyés.
fn nettoyer_json(v: &mut Value) {
    match v {
        Value::Object(o) => {
            for (cle, v) in o.iter_mut() {
                let c = cle.to_lowercase();
                if ["jeton", "mdp", "mot_de_passe", "password", "proxy", "email", "ssid", "wifi", "raccourci", "note", "numero", "imei", "serie"].iter().any(|s| c.contains(s) || c == "code")
                    && !v.is_boolean()
                    && !v.is_null()
                {
                    *v = json!("…");
                } else {
                    nettoyer_json(v);
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(nettoyer_json),
        Value::String(s) => *s = nettoyer(s),
        _ => {}
    }
}

// ------------------------------------------------------------ journaux à envoyer

/// Le journal de l'app, celui de la ferme et ceux des sessions (jamais les autres fichiers de ces dossiers).
fn journaux() -> Vec<(String, PathBuf)> {
    let ferme = crate::maison().join("ios-ferme");
    let mut l = vec![("app".to_owned(), dossier().join("app.log")), ("ferme".to_owned(), ferme.join("ferme.log"))];
    let mut sessions: Vec<PathBuf> = std::fs::read_dir(ferme.join("journaux"))
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "log")).collect())
        .unwrap_or_default();
    sessions.sort();
    l.extend(sessions.into_iter().map(|p| (format!("journaux/{}", p.file_stem().unwrap_or_default().to_string_lossy()), p)));
    l
}

/// Les lignes entières écrites après `depuis`, au plus `max` octets : (texte nettoyé, nouvelle position).
/// Un fichier devenu plus court a été recommencé : relu du début.
fn suite(fichier: &Path, depuis: u64, max: usize) -> Option<(String, u64)> {
    let mut f = std::fs::File::open(fichier).ok()?;
    let taille = f.metadata().ok()?.len();
    let depuis = if taille < depuis { 0 } else { depuis };
    f.seek(SeekFrom::Start(depuis)).ok()?;
    let mut octets = Vec::new();
    f.take(max as u64).read_to_end(&mut octets).ok()?;
    // une ligne en cours d'écriture attend la prochaine fois (sauf si elle remplit tout à elle seule)
    let fin = match octets.iter().rposition(|b| *b == b'\n') {
        Some(i) => i + 1,
        None if octets.len() == max => max,
        None => return None,
    };
    let texte: String = String::from_utf8_lossy(&octets[..fin])
        .lines()
        .map(|l| nettoyer(&l.chars().take(2000).collect::<String>()) + "\n")
        .collect();
    Some((texte, depuis + fin as u64))
}

/// Ce qui est nouveau dans tous les journaux, et les positions à retenir une fois l'envoi reçu.
fn nouveautes(lus: &HashMap<String, u64>) -> (Vec<Value>, HashMap<String, u64>) {
    let (mut blocs, mut positions, mut reste) = (vec![], lus.clone(), PAR_ENVOI);
    for (nom, fichier) in journaux() {
        if reste < 10_000 {
            break;
        }
        if let Some((texte, position)) = suite(&fichier, lus.get(&nom).copied().unwrap_or(0), reste) {
            reste = reste.saturating_sub(texte.len());
            blocs.push(json!({"journal": nettoyer(&nom), "texte": texte}));
            positions.insert(nom, position);
        }
    }
    (blocs, positions)
}

// ------------------------------------------------------------ chiffrement et ordres

struct Longueur;
impl hkdf::KeyType for Longueur {
    fn len(&self) -> usize {
        32
    }
}

/// [1][clé éphémère, 32][AES-256-GCM du gzip]. Une clé neuve par envoi : le nonce fixe ne sert qu'une fois.
fn chiffrer(clair: &[u8], pour: &[u8], id: &str) -> Result<Vec<u8>, String> {
    let rate = |_: ring::error::Unspecified| "chiffrement impossible".to_owned();
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(clair).map_err(|e| e.to_string())?;
    let mut donnees = gz.finish().map_err(|e| e.to_string())?;
    let alea = ring::rand::SystemRandom::new();
    let ephemere = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &alea).map_err(rate)?;
    let publique = ephemere.compute_public_key().map_err(rate)?.as_ref().to_vec();
    let sel = [publique.as_slice(), pour].concat();
    let cle = agreement::agree_ephemeral(ephemere, &agreement::UnparsedPublicKey::new(&agreement::X25519, pour), |commun| {
        let mut cle = [0u8; 32];
        hkdf::Salt::new(hkdf::HKDF_SHA256, &sel).extract(commun).expand(&[b"ios-scrcpy diagnostic 1"], Longueur).and_then(|o| o.fill(&mut cle)).map(|_| cle)
    })
    .map_err(rate)?
    .map_err(rate)?;
    let cle = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &cle).map_err(rate)?);
    cle.seal_in_place_append_tag(aead::Nonce::assume_unique_for_key([0; 12]), aead::Aad::from(id.as_bytes()), &mut donnees).map_err(rate)?;
    Ok([&[1u8], publique.as_slice(), donnees.as_slice()].concat())
}

/// L'ordre, s'il est signé par le développeur, pour cette installation, pas périmé, pas déjà suivi, et dans la liste.
fn verifier_ordre(o: &Value, cle: &[u8], id: &str, dernier: u64, t: u64) -> Result<Value, &'static str> {
    let charge = o["charge"].as_str().ok_or("illisible")?;
    let sign = STANDARD.decode(o["signature"].as_str().unwrap_or("")).map_err(|_| "illisible")?;
    signature::UnparsedPublicKey::new(&signature::ED25519, cle)
        .verify(format!("ios-scrcpy ordre\n{charge}").as_bytes(), &sign)
        .map_err(|_| "signature refusée")?;
    let v: Value = serde_json::from_str(charge).map_err(|_| "illisible")?;
    if v["id"] != id {
        return Err("destiné à une autre installation");
    }
    if v["n"].as_u64().unwrap_or(0) <= dernier {
        return Err("déjà suivi");
    }
    if v["expire"].as_u64().unwrap_or(0) < t {
        return Err("périmé");
    }
    if !ORDRES.contains(&v["op"].as_str().unwrap_or("")) {
        return Err("demande inconnue");
    }
    Ok(v)
}

fn cle_publique(texte: &str) -> Vec<u8> {
    STANDARD.decode(texte.trim()).unwrap_or_default()
}

// ------------------------------------------------------------ commandes de l'interface

#[tauri::command]
pub fn diagnostic_etat() -> Value {
    let f = ETAT.lock().unwrap();
    let e = ENVOI.lock().unwrap();
    json!({
        "choix": f.choix,
        // le début du numéro, à donner au développeur pour qu'il retrouve cette installation
        "numero": if f.jeton.is_empty() { String::new() } else { numero(&f.jeton)[..8].to_uppercase() },
        "depuis": f.depuis, "dernier_envoi": e.0, "erreur": e.1,
        "demandes": DEMANDES.lock().unwrap().iter().collect::<Vec<_>>(),
    })
}

/// La réponse à la fenêtre, ou l'interrupteur des Paramètres. Oui : les journaux partent à partir de maintenant.
/// Non : plus rien ne part, et ce qui a été reçu est effacé du serveur.
#[tauri::command]
pub async fn diagnostic_choisir(oui: bool) -> Result<Value, String> {
    let ancien = {
        let mut f = ETAT.lock().unwrap();
        let ancien = f.clone();
        if oui {
            if f.choix != "oui" {
                let mut o = [0u8; 24];
                ring::rand::SystemRandom::new().fill(&mut o).map_err(|_| "aléa du système indisponible")?;
                let lus = journaux().into_iter().filter_map(|(n, p)| Some((n, std::fs::metadata(p).ok()?.len()))).collect();
                *f = Fichier { choix: "oui".into(), jeton: hex(&o), depuis: maintenant(), dernier_ordre: 0, lus };
            }
        } else {
            *f = Fichier { choix: "non".into(), ..Default::default() };
        }
        ecrire(&f);
        ancien
    };
    noter(&format!("aide à distance : {}", if oui { "acceptée" } else { "refusée" }));
    if oui {
        REVEIL.notify_one();
    } else if !ancien.jeton.is_empty() {
        DEMANDES.lock().unwrap().clear();
        *ENVOI.lock().unwrap() = Default::default();
        let r = requete(&reqwest::Client::new(), reqwest::Method::DELETE, "moi", &ancien.jeton).send().await;
        if !r.as_ref().is_ok_and(|r| r.status().is_success()) {
            noter("aide à distance : effacement pas confirmé par le serveur (les envois s'y effacent seuls après 14 jours)");
            return Err("Plus rien n'est envoyé. Le serveur n'a pas confirmé l'effacement de ce qu'il avait reçu : il s'efface seul au bout de 14 jours.".into());
        }
    }
    Ok(diagnostic_etat())
}

/// Une ligne de l'interface dans le journal de l'app.
#[tauri::command]
pub fn journal_app(texte: String) {
    noter(&format!("interface : {}", texte.chars().take(3000).collect::<String>()));
}

// ------------------------------------------------------------ envois

fn requete(client: &reqwest::Client, methode: reqwest::Method, route: &str, jeton: &str) -> reqwest::RequestBuilder {
    let serveur = std::env::var("SCX_DIAG_SERVEUR").unwrap_or_else(|_| SERVEUR.into());
    client
        .request(methode, format!("{serveur}/v1/{route}"))
        .header("User-Agent", "ios-scrcpy")
        .header("X-Id", numero(jeton))
        .header("X-Jeton", jeton)
        .timeout(Duration::from_secs(30))
}

/// Un passage : envoie `messages` et les journaux nouveaux, ou demande seulement s'il y a un ordre. Rend la réponse.
async fn passer(client: &reqwest::Client, f: &Fichier, mut contenu: Value) -> Result<Value, String> {
    let (blocs, positions) = nouveautes(&f.lus);
    let r = if blocs.is_empty() && contenu.is_null() {
        requete(client, reqwest::Method::GET, "attente", &f.jeton)
    } else {
        if contenu.is_null() {
            contenu = json!({});
        }
        contenu["version"] = env!("CARGO_PKG_VERSION").into();
        contenu["systeme"] = std::env::consts::OS.into();
        contenu["heure"] = chrono::Local::now().to_rfc3339().into();
        contenu["blocs"] = blocs.into();
        let corps = chiffrer(contenu.to_string().as_bytes(), &cle_publique(CLE_CHIFFRE), &numero(&f.jeton))?;
        requete(client, reqwest::Method::POST, "envoi", &f.jeton).header("Content-Type", "application/octet-stream").body(corps)
    };
    let r = r.send().await.map_err(|e| e.without_url().to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status().as_u16()));
    }
    let v: Value = r.json().await.map_err(|e| e.without_url().to_string())?;
    let mut g = ETAT.lock().unwrap();
    // accord retiré ou refait pendant l'envoi : rien à retenir
    if g.jeton == f.jeton && g.lus != positions {
        g.lus = positions;
        ecrire(&g);
    }
    Ok(v)
}

/// Ordinateur : ce qui aide à comprendre une lenteur (processeur, mémoire, carte graphique). Lu une fois.
async fn materiel() -> Value {
    const WINDOWS: &str = r#"$ProgressPreference='SilentlyContinue';[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);$o=Get-CimInstance Win32_OperatingSystem
"$($o.Caption) $($o.Version)";Get-CimInstance Win32_ComputerSystem|%{"$($_.Manufacturer) $($_.Model)"};Get-CimInstance Win32_Processor|%{"$($_.Name) · $($_.NumberOfLogicalProcessors) fils"}
"$([math]::Round($o.TotalVisibleMemorySize/1MB)) Go";Get-CimInstance Win32_VideoController|%{"$($_.Name) · pilote $($_.DriverVersion) · $($_.CurrentHorizontalResolution)x$($_.CurrentVerticalResolution) à $($_.CurrentRefreshRate) Hz"}
Get-Service 'Apple Mobile Device Service' -ErrorAction SilentlyContinue|%{"service Apple : $($_.Status)"};(powercfg /getactivescheme) -replace '.*\(','alimentation : ' -replace '\)',''"#;
    let mut c = if cfg!(windows) { crate::poste::cmd("powershell") } else { crate::poste::cmd("sh") };
    if cfg!(windows) {
        c.args(["-NoProfile", "-NonInteractive", "-Command", WINDOWS]);
    } else {
        c.args(["-c", "sw_vers -productVersion; sysctl -n hw.model machdep.cpu.brand_string hw.memsize"]);
    }
    let sortie = c.kill_on_drop(true).stdin(std::process::Stdio::null()).output();
    match tokio::time::timeout(Duration::from_secs(30), sortie).await {
        Ok(Ok(o)) => json!(String::from_utf8_lossy(&o.stdout).lines().map(|l| nettoyer(l.trim())).filter(|l| !l.is_empty()).collect::<Vec<_>>()),
        Ok(Err(e)) => json!(format!("illisible : {e}")),
        Err(_) => json!("illisible : pas de réponse en 30 s"),
    }
}

/// Fait ce qui est demandé (déjà vérifié) et rend le résultat.
async fn suivre(app: &tauri::AppHandle, o: &Value) -> Value {
    use tauri::{Emitter, Manager};
    let etat = app.state::<crate::Etat>();
    let locale = &crate::toutes_machines()[0];
    let tel = o["params"]["tel"].as_str().unwrap_or("").to_owned();
    let resultat = match o["op"].as_str().unwrap_or("") {
        "etat" => match etat.appel(locale, reqwest::Method::GET, "ferme", None).await {
            Ok(ferme) => Ok(json!({"ferme": ferme, "materiel": materiel().await})),
            Err(e) => Ok(json!({"ferme": format!("illisible : {e}"), "materiel": materiel().await})),
        },
        // la page répond par le journal de l'app (carte graphique vue par le navigateur, décodage, écran affiché)
        "interface" => app.emit("diag_interface", ()).map(|_| json!("dans le journal de l'app")).map_err(|e| e.to_string()),
        "iphones" => match crate::scx_local() {
            None => Err("programme scx introuvable".into()),
            Some(scx) => {
                let c = crate::poste::cmd(scx).args(["diag", "--tous", "--json"]).kill_on_drop(true).stdin(std::process::Stdio::null()).output();
                match tokio::time::timeout(Duration::from_secs(120), c).await {
                    Ok(Ok(s)) if s.status.success() => Ok(serde_json::from_slice(&s.stdout).unwrap_or_else(|_| json!(String::from_utf8_lossy(&s.stdout)))),
                    Ok(Ok(s)) => Err(String::from_utf8_lossy(&s.stderr).trim().to_owned()),
                    Ok(Err(e)) => Err(e.to_string()),
                    Err(_) => Err("pas fini en 2 min".into()),
                }
            }
        },
        "version" => crate::verifier_maj().await,
        "video" => match o["params"]["mode"].as_str() {
            Some(mode) if ["", "wda", "coredevice", "captures"].contains(&mode) => etat.appel(locale, reqwest::Method::POST, "video", Some(json!({"tel": tel, "mode": mode}))).await,
            _ => Err("mode vidéo inconnu".into()),
        },
        "relancer_session" => etat.appel(locale, reqwest::Method::POST, "relancer_session", Some(json!({"tel": tel}))).await,
        _ => Err("demande inconnue".into()),
    };
    let mut v = match resultat {
        Ok(v) => json!({"ok": true, "resultat": v}),
        Err(e) => json!({"ok": false, "erreur": e}),
    };
    nettoyer_json(&mut v);
    v["op"] = o["op"].clone();
    v["n"] = o["n"].clone();
    v
}

/// Tourne tant que l'app est ouverte ; ne fait rien sans accord.
pub async fn tourner(app: tauri::AppHandle) {
    use tauri::Emitter;
    let client = reqwest::Client::new();
    let mut bonjour = String::new(); // l'installation déjà présentée depuis l'ouverture de l'app
    let mut a_dire = Value::Null;
    loop {
        let f = ETAT.lock().unwrap().clone();
        let mut pause = PAUSE;
        if f.choix == "oui" {
            if bonjour != f.jeton {
                a_dire = json!({"bonjour": {"materiel": materiel().await, "depuis": f.depuis}});
                bonjour = f.jeton.clone();
            }
            match passer(&client, &f, a_dire.clone()).await {
                Ok(v) => {
                    a_dire = Value::Null;
                    *ENVOI.lock().unwrap() = (maintenant(), String::new());
                    if v["direct"] == true {
                        pause = PAUSE_DIRECT;
                    }
                    let mut resultats = vec![];
                    for o in v["ordres"].as_array().into_iter().flatten().take(10) {
                        // relu à chaque ordre : l'accord a pu être retiré entre deux
                        let g = ETAT.lock().unwrap().clone();
                        if g.choix != "oui" || g.jeton != f.jeton {
                            break;
                        }
                        match verifier_ordre(o, &cle_publique(CLE_ORDRES), &numero(&g.jeton), g.dernier_ordre, maintenant()) {
                            Ok(o) => {
                                {
                                    let mut g = ETAT.lock().unwrap();
                                    g.dernier_ordre = o["n"].as_u64().unwrap_or(0);
                                    ecrire(&g);
                                }
                                noter(&format!("aide à distance, demande : {} {}", o["op"], o["params"]));
                                let demande = json!({"heure": maintenant(), "op": o["op"], "tel": o["params"]["tel"]});
                                let _ = app.emit("diag_demande", &demande);
                                {
                                    let mut d = DEMANDES.lock().unwrap();
                                    d.push_front(demande);
                                    d.truncate(20);
                                }
                                resultats.push(suivre(&app, &o).await);
                            }
                            Err("déjà suivi") => {}
                            Err(e) => noter(&format!("aide à distance, demande ignorée : {e}")),
                        }
                    }
                    if !resultats.is_empty() {
                        a_dire = json!({"resultats": resultats});
                        pause = Duration::from_millis(300);
                    }
                }
                Err(e) => {
                    let mut d = ENVOI.lock().unwrap();
                    if d.1 != e {
                        noter(&format!("aide à distance : envoi raté : {e}"));
                    }
                    d.1 = e;
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = REVEIL.notified() => {}
        }
    }
}

#[cfg(test)]
mod essais {
    use super::*;
    use ring::signature::KeyPair;

    #[test]
    fn rien_de_secret_ne_sort() {
        for (avant, apres) in [
            ("GET http://127.0.0.1:8701/flux?jeton=abc123&x=1 refusé", "GET http://127.0.0.1:8701/flux refusé"),
            ("lien https://exemple.fr/compte/42?k=v, fin", "lien https://exemple.fr/…, fin"),
            ("proxy http://moi:motdepasse@10.0.0.2:8080", "proxy http://10.0.0.2:8080"),
            ("jeton=SECRET&suite", "jeton=…&suite"),
            (r#"{"jeton": "SECRET", "nom": "a"}"#, r#"{"jeton": "…", "nom": "a"}"#),
            (r#"{"mdp":"avec espace","n":1}"#, r#"{"mdp":"…","n":1}"#),
            ("Authorization: Bearer SECRET", "Authorization: … …"),
            ("code 123456 tapé", "code … tapé"),
            ("ferme : HTTP code 403", "ferme : HTTP code 403"),
            ("code : pavé absent", "code : pavé absent"),
            ("compte moi.meme+x@exemple.fr connecté", "compte …@… connecté"),
            ("ssh octo@192.168.1.4", "ssh octo@192.168.1.4"),
            ("iPhone 00008101-000A1B2C3D4E5F60 prêt", "iPhone …4E5F60 prêt"),
            ("wifi : profil « Maison 5G » posé", "wifi : profil « … » posé"),
            ("bouton « Autoriser » touché", "bouton « Autoriser » touché"),
            ("vidéo CoreDevice : 59.9 i/s, 12.40 Mbit/s", "vidéo CoreDevice : 59.9 i/s, 12.40 Mbit/s"),
        ] {
            assert_eq!(nettoyer(avant), apres);
        }
        let maison = crate::maison().join("ios-ferme/x.log");
        assert!(nettoyer(&maison.to_string_lossy()).starts_with('~'));
        let mut v = json!({"telephones": [{"nom": "a", "jeton": "SECRET", "proxy_4g": {"hote": "SECRET"}, "code_connu": true, "code": "SECRET", "codec": "hvc1", "udid": "00008101000A1B2C3D4E5F60"}]});
        nettoyer_json(&mut v);
        assert_eq!(v, json!({"telephones": [{"nom": "a", "jeton": "…", "proxy_4g": "…", "code_connu": true, "code": "…", "codec": "hvc1", "udid": "…4E5F60"}]}));
    }

    #[test]
    fn suite_des_journaux() {
        let f = std::env::temp_dir().join(format!("scx-diag-{}.log", std::process::id()));
        std::fs::write(&f, "un\ndeux\ntro").unwrap();
        assert_eq!(suite(&f, 0, 1000), Some(("un\ndeux\n".into(), 8)));
        assert_eq!(suite(&f, 8, 1000), None, "ligne pas finie");
        std::fs::write(&f, "un\ndeux\ntrois é\n").unwrap();
        assert_eq!(suite(&f, 8, 1000), Some(("trois é\n".into(), 17)));
        assert_eq!(suite(&f, 17, 1000), None);
        // recommencé plus court : relu du début
        std::fs::write(&f, "neuf\n").unwrap();
        assert_eq!(suite(&f, 17, 1000), Some(("neuf\n".into(), 5)));
        // coupé à la taille permise, sur une fin de ligne
        assert_eq!(suite(&f, 0, 3), Some(("neu\n".into(), 3)));
        std::fs::remove_file(&f).unwrap();
    }

    #[test]
    fn seuls_les_ordres_signes_sont_suivis() {
        let alea = ring::rand::SystemRandom::new();
        let paire = || signature::Ed25519KeyPair::from_pkcs8(signature::Ed25519KeyPair::generate_pkcs8(&alea).unwrap().as_ref()).unwrap();
        let (bonne, autre) = (paire(), paire());
        let ordre = |p: &signature::Ed25519KeyPair, c: Value| {
            let charge = c.to_string();
            json!({"signature": STANDARD.encode(p.sign(format!("ios-scrcpy ordre\n{charge}").as_bytes())), "charge": charge})
        };
        let c = json!({"id": "a", "n": 5, "op": "etat", "expire": 100});
        let verifier = |o: &Value| verifier_ordre(o, bonne.public_key().as_ref(), "a", 4, 50).map(|_| ());
        assert_eq!(verifier(&ordre(&bonne, c.clone())), Ok(()));
        assert_eq!(verifier(&ordre(&autre, c.clone())), Err("signature refusée"));
        let mut change = ordre(&bonne, c.clone());
        change["charge"] = change["charge"].as_str().unwrap().replace("etat", "video").into();
        assert_eq!(verifier(&change), Err("signature refusée"));
        for (cle, v, raison) in [("id", json!("b"), "destiné à une autre installation"), ("n", json!(4), "déjà suivi"), ("expire", json!(49), "périmé"), ("op", json!("shell"), "demande inconnue")] {
            let mut c = c.clone();
            c[cle] = v;
            assert_eq!(verifier(&ordre(&bonne, c)), Err(raison));
        }
    }

    /// Accord, envoi, retrait : contre le vrai service, dans un dossier personnel d'essai.
    /// HOME=$(mktemp -d) cargo test -p scx-app accord_envoi_retrait -- --ignored
    #[tokio::test]
    #[ignore = "parle au service en ligne"]
    #[allow(deprecated)]
    async fn accord_envoi_retrait() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        assert!(!chemin().exists(), "à lancer avec un HOME vide");
        assert_eq!(diagnostic_etat()["choix"], "");
        noter("avant l'accord");
        diagnostic_choisir(true).await.unwrap();
        let f = ETAT.lock().unwrap().clone();
        let (blocs, _) = nouveautes(&f.lus);
        assert!(!json!(blocs).to_string().contains("avant l'accord"), "rien d'écrit avant l'accord ne part");
        let client = reqwest::Client::new();
        assert_eq!(passer(&client, &f, json!({"essai": true})).await.unwrap(), json!({"direct": false, "ordres": []}));
        let v = diagnostic_choisir(false).await.expect("effacement confirmé");
        assert_eq!((v["choix"].as_str(), v["numero"].as_str()), (Some("non"), Some("")));
        assert!(!std::fs::read_to_string(chemin()).unwrap().contains(&f.jeton));
    }

    #[test]
    fn cles_du_developpeur_livrees() {
        assert_eq!(cle_publique(CLE_CHIFFRE).len(), 32);
        assert_eq!(cle_publique(CLE_ORDRES).len(), 32);
        let c = chiffrer(b"bonjour", &cle_publique(CLE_CHIFFRE), "a").unwrap();
        assert!(c[0] == 1 && c.len() > 33 + 16);
    }
}

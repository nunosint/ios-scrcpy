//! Connexion au site du Mac : mot de passe, clés d'accès (passkeys, WebAuthn) et appareils de confiance.
//! Tout est gardé sur le Mac dans ~/.config/scx/site.json :
//! - le mot de passe en PBKDF2-SHA256 (sel aléatoire, 210 000 tours), jamais en clair ;
//! - les clés d'accès : identifiant et clé publique P-256 (ES256, celle des iPhone, Mac et gestionnaires de mots
//!   de passe) ; la signature est vérifiée ici à chaque connexion ;
//! - les appareils connectés : l'empreinte SHA-256 de leur jeton de session (le jeton lui-même n'est que dans le
//!   navigateur). Appareil de confiance : 90 jours, prolongés à chaque visite ; sinon 12 heures.
//! Le jeton de la ferme de ce Mac reste un passe-partout (premier accès, avant d'avoir choisi un mot de passe).

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::{digest, pbkdf2, rand::SecureRandom, signature};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const TOURS: u32 = 210_000;
const CONFIANCE_S: u64 = 90 * 86_400;
const SESSION_S: u64 = 12 * 3_600;
pub const MDP_MIN: usize = 6;

#[derive(Serialize, Deserialize, Default, Clone)]
struct MotDePasse {
    sel: String,
    empreinte: String,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Appareil {
    id: String,
    nom: String,
    /// SHA-256 du jeton de session, en hexadécimal
    empreinte: String,
    confiance: bool,
    cree: u64,
    vu: u64,
    expire: u64,
    /// comment : mot de passe, clé d'accès, jeton
    par: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Cle {
    id: String,
    nom: String,
    /// point public P-256 non compressé (65 octets), base64
    publique: String,
    compteur: u32,
    cree: u64,
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct Fichier {
    #[serde(default)]
    mot_de_passe: Option<MotDePasse>,
    #[serde(default)]
    appareils: Vec<Appareil>,
    #[serde(default)]
    cles: Vec<Cle>,
    /// identifiant WebAuthn de l'utilisateur (un seul : la personne qui a l'app)
    #[serde(default)]
    utilisateur: String,
}

static ETAT: LazyLock<Mutex<Fichier>> = LazyLock::new(|| Mutex::new(lire()));
/// défis WebAuthn en cours : défi → (créé, inscription ?)
static DEFIS: LazyLock<Mutex<HashMap<String, (Instant, bool)>>> = LazyLock::new(Default::default);
/// échecs récents de mot de passe (frein contre les essais en rafale)
static ECHECS: LazyLock<Mutex<Vec<Instant>>> = LazyLock::new(Default::default);

fn chemin() -> PathBuf {
    crate::maison().join(".config/scx/site.json")
}

fn lire() -> Fichier {
    std::fs::read(chemin()).ok().and_then(|o| serde_json::from_slice(&o).ok()).unwrap_or_default()
}

fn ecrire(f: &Fichier) {
    let c = chemin();
    let _ = std::fs::create_dir_all(c.parent().unwrap());
    let tmp = c.with_extension("json.tmp");
    if std::fs::write(&tmp, serde_json::to_vec_pretty(f).unwrap()).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        let _ = std::fs::rename(tmp, c);
    }
}

fn maintenant() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn aleatoire(n: usize) -> Vec<u8> {
    let mut o = vec![0; n];
    ring::rand::SystemRandom::new().fill(&mut o).expect("aléa du système");
    o
}

fn hex(o: &[u8]) -> String {
    o.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256(o: &[u8]) -> Vec<u8> {
    digest::digest(&digest::SHA256, o).as_ref().to_vec()
}

/// Comparaison en temps constant (un mot de passe ou un jeton ne se devine pas octet par octet)
fn egaux(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn deriver(mdp: &str, sel: &[u8]) -> Vec<u8> {
    let mut o = vec![0; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, NonZeroU32::new(TOURS).unwrap(), sel, mdp.as_bytes(), &mut o);
    o
}

/// Nom lisible de l'appareil, d'après son navigateur
pub fn nom_appareil(agent: &str) -> String {
    let a = agent.to_lowercase();
    let appareil = if a.contains("iphone") {
        "iPhone"
    } else if a.contains("ipad") {
        "iPad"
    } else if a.contains("android") {
        "Android"
    } else if a.contains("macintosh") || a.contains("mac os") {
        "Mac"
    } else if a.contains("windows") {
        "PC Windows"
    } else if a.contains("linux") {
        "Linux"
    } else {
        "Appareil"
    };
    let navigateur = if a.contains("edg/") {
        "Edge"
    } else if a.contains("firefox") || a.contains("fxios") {
        "Firefox"
    } else if a.contains("chrome") || a.contains("crios") {
        "Chrome"
    } else if a.contains("safari") {
        "Safari"
    } else {
        ""
    };
    if navigateur.is_empty() { appareil.into() } else { format!("{appareil} · {navigateur}") }
}

// ------------------------------------------------------------ état public

pub fn resume() -> Value {
    let f = ETAT.lock().unwrap();
    json!({ "mot_de_passe": f.mot_de_passe.is_some(), "cles": !f.cles.is_empty() })
}

/// Le jeton présenté ouvre-t-il le site ? Renvoie l'identifiant de l'appareil (vide pour le jeton de la ferme).
pub fn verifier(jeton: &str, jeton_ferme: &str) -> Option<String> {
    if jeton.is_empty() {
        return None;
    }
    if !jeton_ferme.is_empty() && egaux(jeton.as_bytes(), jeton_ferme.as_bytes()) {
        return Some(String::new());
    }
    let e = hex(&sha256(jeton.as_bytes()));
    let t = maintenant();
    let mut f = ETAT.lock().unwrap();
    let a = f.appareils.iter_mut().find(|a| egaux(a.empreinte.as_bytes(), e.as_bytes()) && a.expire > t)?;
    let id = a.id.clone();
    // passage noté au plus une fois par heure (pas d'écriture à chaque requête)
    if t.saturating_sub(a.vu) > 3_600 {
        a.vu = t;
        if a.confiance {
            a.expire = t + CONFIANCE_S;
        }
        let copie = f.clone();
        drop(f);
        ecrire(&copie);
    }
    Some(id)
}

fn ouvrir_session(f: &mut Fichier, agent: &str, confiance: bool, par: &str) -> String {
    let jeton = URL_SAFE_NO_PAD.encode(aleatoire(32));
    let t = maintenant();
    f.appareils.retain(|a| a.expire > t);
    f.appareils.push(Appareil {
        id: hex(&aleatoire(6)),
        nom: nom_appareil(agent),
        empreinte: hex(&sha256(jeton.as_bytes())),
        confiance,
        cree: t,
        vu: t,
        expire: t + if confiance { CONFIANCE_S } else { SESSION_S },
        par: par.into(),
    });
    jeton
}

fn trop_d_echecs() -> bool {
    let mut e = ECHECS.lock().unwrap();
    e.retain(|t| t.elapsed() < Duration::from_secs(300));
    e.len() >= 8
}

/// Connexion par mot de passe (ou par le jeton de la ferme, tant qu'aucun mot de passe n'est choisi… et après :
/// il reste le passe-partout de secours).
pub fn connexion_mdp(mdp: &str, confiance: bool, agent: &str, jeton_ferme: &str) -> Result<Value, (u16, String)> {
    if trop_d_echecs() {
        return Err((429, "Trop d'essais : réessaie dans quelques minutes".into()));
    }
    let mdp = mdp.trim_end_matches(['\n', '\r']);
    let mut f = ETAT.lock().unwrap();
    let par_jeton = !jeton_ferme.is_empty() && egaux(mdp.trim().as_bytes(), jeton_ferme.as_bytes());
    let par_mdp = f.mot_de_passe.as_ref().is_some_and(|m| {
        let sel = STANDARD.decode(&m.sel).unwrap_or_default();
        egaux(&deriver(mdp, &sel), &STANDARD.decode(&m.empreinte).unwrap_or_default())
    });
    if !par_jeton && !par_mdp {
        drop(f);
        ECHECS.lock().unwrap().push(Instant::now());
        return Err((403, if resume()["mot_de_passe"] == true { "Mot de passe incorrect".into() } else { "Code incorrect".into() }));
    }
    let jeton = ouvrir_session(&mut f, agent, confiance, if par_mdp { "mot de passe" } else { "jeton" });
    let premier = f.mot_de_passe.is_none();
    let copie = f.clone();
    drop(f);
    ecrire(&copie);
    Ok(json!({ "jeton": jeton, "choisir_mdp": premier }))
}

pub fn definir_mdp(mdp: &str) -> Result<(), String> {
    if mdp.chars().count() < MDP_MIN {
        return Err(format!("Au moins {MDP_MIN} caractères"));
    }
    let sel = aleatoire(16);
    let mut f = ETAT.lock().unwrap();
    f.mot_de_passe = Some(MotDePasse { sel: STANDARD.encode(&sel), empreinte: STANDARD.encode(deriver(mdp, &sel)) });
    let copie = f.clone();
    drop(f);
    ecrire(&copie);
    Ok(())
}

pub fn deconnecter(id: &str) {
    if id.is_empty() {
        return;
    }
    let mut f = ETAT.lock().unwrap();
    f.appareils.retain(|a| a.id != id);
    let copie = f.clone();
    drop(f);
    ecrire(&copie);
}

/// Pour les réglages : appareils connectés et clés d'accès
pub fn securite(actuel: &str) -> Value {
    let t = maintenant();
    let f = ETAT.lock().unwrap();
    let mut appareils: Vec<&Appareil> = f.appareils.iter().filter(|a| a.expire > t).collect();
    appareils.sort_by_key(|a| std::cmp::Reverse(a.vu));
    json!({
        "mot_de_passe": f.mot_de_passe.is_some(),
        "appareils": appareils.iter().map(|a| json!({"id": a.id, "nom": a.nom, "confiance": a.confiance, "vu": a.vu, "cree": a.cree, "expire": a.expire, "par": a.par, "actuel": a.id == actuel})).collect::<Vec<_>>(),
        "cles": f.cles.iter().map(|c| json!({"id": c.id, "nom": c.nom, "cree": c.cree})).collect::<Vec<_>>(),
    })
}

pub fn retirer(appareil: Option<&str>, cle: Option<&str>) {
    let mut f = ETAT.lock().unwrap();
    if let Some(a) = appareil {
        f.appareils.retain(|x| x.id != a);
    }
    if let Some(c) = cle {
        f.cles.retain(|x| x.id != c);
    }
    let copie = f.clone();
    drop(f);
    ecrire(&copie);
}

// ------------------------------------------------------------ clés d'accès (WebAuthn)

fn nouveau_defi(inscription: bool) -> String {
    let d = URL_SAFE_NO_PAD.encode(aleatoire(32));
    let mut m = DEFIS.lock().unwrap();
    m.retain(|_, (t, _)| t.elapsed() < Duration::from_secs(180));
    m.insert(d.clone(), (Instant::now(), inscription));
    d
}

fn prendre_defi(d: &str, inscription: bool) -> bool {
    matches!(DEFIS.lock().unwrap().remove(d), Some((t, i)) if i == inscription && t.elapsed() < Duration::from_secs(180))
}

/// Le domaine de la page (sans port) : c'est l'identifiant de la clé d'accès (rpId)
pub fn domaine(hote: &str) -> String {
    let h = hote.trim();
    if h.starts_with('[') {
        return h.split(']').next().unwrap_or("").trim_start_matches('[').to_owned();
    }
    h.rsplit_once(':').map(|(d, _)| d).unwrap_or(h).to_lowercase()
}

/// Vérifie clientDataJSON : type, défi (consommé), origine sur le même domaine, en https (ou localhost)
fn verifier_client(client: &[u8], type_: &str, rp: &str, inscription: bool) -> Result<(), String> {
    let v: Value = serde_json::from_slice(client).map_err(|_| "réponse de la clé illisible")?;
    if v["type"] != type_ {
        return Err("réponse de la clé inattendue".into());
    }
    if !prendre_defi(v["challenge"].as_str().unwrap_or(""), inscription) {
        return Err("demande expirée : recommence".into());
    }
    let origine = v["origin"].as_str().unwrap_or("");
    let (schema, reste) = origine.split_once("://").unwrap_or(("", ""));
    let ok = domaine(reste) == rp && (schema == "https" || rp == "localhost");
    if !ok {
        return Err(format!("clé d'accès demandée depuis une autre adresse ({origine})"));
    }
    Ok(())
}

pub fn debut_inscription(hote: &str) -> Value {
    let mut f = ETAT.lock().unwrap();
    if f.utilisateur.is_empty() {
        f.utilisateur = URL_SAFE_NO_PAD.encode(aleatoire(16));
        let copie = f.clone();
        drop(f);
        ecrire(&copie);
        f = ETAT.lock().unwrap();
    }
    json!({
        "defi": nouveau_defi(true),
        "rp": domaine(hote),
        "utilisateur": f.utilisateur,
        "exclure": f.cles.iter().map(|c| c.id.clone()).collect::<Vec<_>>(),
    })
}

/// Fin d'inscription : la clé publique arrive en SPKI (AuthenticatorAttestationResponse.getPublicKey()),
/// ES256 seulement.
pub fn fin_inscription(hote: &str, corps: &Value) -> Result<(), String> {
    let rp = domaine(hote);
    let b = |k: &str| URL_SAFE_NO_PAD.decode(corps[k].as_str().unwrap_or("").trim_end_matches('=')).map_err(|_| format!("{k} illisible"));
    if corps["alg"].as_i64() != Some(-7) {
        return Err("type de clé non pris en charge (ES256 seulement)".into());
    }
    verifier_client(&b("client")?, "webauthn.create", &rp, true)?;
    let spki = b("publique")?;
    // SPKI P-256 : le point non compressé (04 || X || Y) termine la structure
    if spki.len() < 65 || spki[spki.len() - 65] != 4 {
        return Err("clé publique inattendue".into());
    }
    let point = spki[spki.len() - 65..].to_vec();
    let id = corps["id"].as_str().unwrap_or("").to_owned();
    if id.is_empty() {
        return Err("identifiant de clé manquant".into());
    }
    let nom = corps["nom"].as_str().filter(|n| !n.trim().is_empty()).map(|n| n.trim().chars().take(60).collect()).unwrap_or("Clé d'accès".to_owned());
    let mut f = ETAT.lock().unwrap();
    f.cles.retain(|c| c.id != id);
    f.cles.push(Cle { id, nom, publique: STANDARD.encode(point), compteur: 0, cree: maintenant() });
    let copie = f.clone();
    drop(f);
    ecrire(&copie);
    Ok(())
}

pub fn debut_connexion(hote: &str) -> Value {
    let f = ETAT.lock().unwrap();
    json!({ "defi": nouveau_defi(false), "rp": domaine(hote), "cles": f.cles.iter().map(|c| c.id.clone()).collect::<Vec<_>>() })
}

pub fn fin_connexion(hote: &str, corps: &Value, agent: &str, confiance: bool) -> Result<Value, (u16, String)> {
    let rp = domaine(hote);
    let b = |k: &str| URL_SAFE_NO_PAD.decode(corps[k].as_str().unwrap_or("").trim_end_matches('=')).map_err(|_| (400, format!("{k} illisible")));
    let id = corps["id"].as_str().unwrap_or("");
    let client = b("client")?;
    let auth = b("auth")?;
    let sig = b("signature")?;
    let cle = ETAT.lock().unwrap().cles.iter().find(|c| c.id == id).cloned().ok_or((403, "Clé d'accès inconnue de ce Mac".to_owned()))?;
    verifier_client(&client, "webauthn.get", &rp, false).map_err(|e| (403, e))?;
    // authenticatorData : SHA-256(rpId) (32) | drapeaux (1) | compteur (4) | …
    if auth.len() < 37 || !egaux(&auth[..32], &sha256(rp.as_bytes())) {
        return Err((403, "clé d'accès d'une autre adresse".into()));
    }
    if auth[32] & 1 == 0 {
        return Err((403, "présence non confirmée sur la clé".into()));
    }
    let compteur = u32::from_be_bytes([auth[33], auth[34], auth[35], auth[36]]);
    let mut signe = auth.clone();
    signe.extend(sha256(&client));
    let publique = STANDARD.decode(&cle.publique).map_err(|_| (500, "clé enregistrée illisible".to_owned()))?;
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, &publique)
        .verify(&signe, &sig)
        .map_err(|_| (403, "signature de la clé refusée".to_owned()))?;
    let mut f = ETAT.lock().unwrap();
    if let Some(c) = f.cles.iter_mut().find(|c| c.id == id) {
        // compteur qui recule : clé copiée (les passkeys synchronisées restent à 0, c'est normal)
        if compteur != 0 && compteur <= c.compteur {
            return Err((403, "clé d'accès refusée (compteur)".into()));
        }
        c.compteur = compteur;
    }
    let jeton = ouvrir_session(&mut f, agent, confiance, "clé d'accès");
    let copie = f.clone();
    drop(f);
    ecrire(&copie);
    Ok(json!({ "jeton": jeton }))
}

#[cfg(test)]
mod essais {
    use super::*;

    #[test]
    fn noms_et_domaines() {
        assert_eq!(nom_appareil("Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit Version/18.0 Mobile Safari/604.1"), "iPhone · Safari");
        assert_eq!(nom_appareil("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/130.0 Safari/537.36"), "Mac · Chrome");
        assert_eq!(domaine("mac.tail.ts.net:9790"), "mac.tail.ts.net");
        assert_eq!(domaine("localhost"), "localhost");
        assert_eq!(domaine("[::1]:8790"), "::1");
    }

    #[test]
    fn pbkdf2_et_comparaison() {
        let sel = b"0123456789abcdef";
        assert_eq!(deriver("secret", sel), deriver("secret", sel));
        assert_ne!(deriver("secret", sel), deriver("Secret", sel));
        assert!(egaux(b"abc", b"abc") && !egaux(b"abc", b"abd") && !egaux(b"abc", b"ab"));
    }

    #[test]
    fn signature_webauthn_verifiee() {
        // une vraie paire P-256, signée comme le ferait un authentificateur
        let rng = ring::rand::SystemRandom::new();
        let pkcs8 = signature::EcdsaKeyPair::generate_pkcs8(&signature::ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap();
        let paire = signature::EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &rng).unwrap();
        use signature::KeyPair;
        let publique = paire.public_key().as_ref().to_vec();
        let mut auth = sha256(b"mac.exemple.ts.net");
        auth.extend([1, 0, 0, 0, 0]);
        let client = br#"{"type":"webauthn.get"}"#;
        let mut signe = auth.clone();
        signe.extend(sha256(client));
        let sig = paire.sign(&rng, &signe).unwrap();
        assert!(signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, &publique).verify(&signe, sig.as_ref()).is_ok());
        signe[0] ^= 1;
        assert!(signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_ASN1, &publique).verify(&signe, sig.as_ref()).is_err());
    }
}

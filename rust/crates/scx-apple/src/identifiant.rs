//! Connexion par identifiant Apple, comme Xcode : mot de passe et code à deux facteurs une fois, puis une
//! session Xcode gardée dans ~/.config/scx/session-apple.json (0600). Elle permet de voir les équipes et l'état de l'abonnement
//! développeur, de lister, réutiliser ou créer le certificat, d'inscrire les iPhones et de faire le profil
//! de WDA, sans clé .p8.
//!
//! Le mot de passe n'est jamais écrit : il sert à la connexion puis disparaît. Les fichiers produits sont les
//! mêmes que par la clé d'API (dossier_signature) : le reste de la chaîne ne change pas.
//!
//! Données d'appareil (« anisette ») : sur Mac, macOS les fournit lui-même (AuthKit, AOSKit), comme pour
//! Xcode ; aucun serveur tiers. Sous Linux : pas encore.

use crate::{IDENTIFIANT_WDA, dossier_signature};
use anyhow::{Context, Result, anyhow, bail};
use isideload::anisette::{AnisetteClientInfo, AnisetteDataGenerator, AnisetteDataResponse, AnisetteProvider};
use isideload::auth::apple_account::{AppToken, AppleAccount, TwoFactorCallbackParams, TwoFactorCallbackResponse};
use isideload::auth::grandslam::GrandSlam;
use isideload::dev::app_ids::AppIdsApi;
use isideload::dev::certificates::CertificatesApi;
use isideload::dev::developer_session::DeveloperSession;
use isideload::dev::device_type::DeveloperDeviceType;
use isideload::dev::devices::DevicesApi;
use isideload::dev::teams::DeveloperTeam;
use rootcause::Report;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::future::Future;
use std::sync::Arc;
use tokio::sync::RwLock;

#[allow(dead_code)]
const TROUSSEAU_SERVICE: &str = "ios-scrcpy identifiant Apple";
#[allow(dead_code)]
const TROUSSEAU_COMPTE: &str = "session-xcode";

/// Une erreur d'isideload en texte lisible (sans les détails sensibles).
fn texte_erreur(e: Report) -> anyhow::Error {
    let brut = format!("{e}");
    // Erreurs de GrandSlam en clair, sans la pile d'isideload
    if let Some(i) = brut.find("Auth error ") {
        let ligne = brut[i..].lines().next().unwrap_or_default();
        let code = ligne.trim_start_matches("Auth error ").split(':').next().unwrap_or_default();
        let message = match code {
            "-20970" | "-22406" | "-20101" => "identifiant ou mot de passe incorrect",
            "-20209" | "-20283" => "compte Apple verrouillé : déverrouille-le sur iforgot.apple.com",
            "-22421" | "-20751" => "trop d'essais : attends un peu avant de réessayer",
            _ => "",
        };
        if !message.is_empty() {
            return anyhow!("{message}");
        }
        return anyhow!("Apple refuse : {}", ligne.trim_start_matches("Auth error "));
    }
    // Première et dernière cause (la dernière dit pourquoi : réseau, délai…)
    let causes: Vec<&str> = brut
        .lines()
        .filter(|l| l.contains('●'))
        .map(|l| l.trim_start_matches([' ', '│', '├', '╰', '●']).trim())
        .collect();
    match (causes.first(), causes.last()) {
        (Some(a), Some(b)) if a != b => anyhow!("{a} : {b}"),
        (Some(a), _) => anyhow!("{a}"),
        _ => anyhow!("{}", brut.trim()),
    }
}

// ---------------------------------------------------------------------------------------------------------
// Données d'appareil fournies par macOS

#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::autoreleasepool;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2::msg_send;
    use std::ffi::{CStr, c_char};

    fn charger(chemin: &CStr) {
        unsafe extern "C" {
            fn dlopen(chemin: *const c_char, mode: i32) -> *mut std::ffi::c_void;
        }
        unsafe {
            dlopen(chemin.as_ptr(), 2);
        }
    }

    fn texte(o: *mut AnyObject) -> Option<String> {
        if o.is_null() {
            return None;
        }
        unsafe {
            let d: *mut AnyObject = msg_send![o, description];
            if d.is_null() {
                return None;
            }
            let c: *const c_char = msg_send![d, UTF8String];
            (!c.is_null()).then(|| CStr::from_ptr(c).to_string_lossy().into_owned())
        }
    }

    pub struct Donnees {
        pub machine: String,
        pub code: String,
        pub appareil: String,
        pub utilisateur: String,
        pub description: String,
        pub serie: String,
    }

    /// Lit les données d'appareil de ce Mac (code à usage unique compris, valable environ une minute).
    pub fn donnees() -> Result<Donnees, String> {
        charger(c"/System/Library/PrivateFrameworks/AuthKit.framework/AuthKit");
        charger(c"/System/Library/PrivateFrameworks/AOSKit.framework/AOSKit");
        autoreleasepool(|_| unsafe {
            let ak = AnyClass::get(c"AKDevice").ok_or("AuthKit absent de ce Mac")?;
            let aos = AnyClass::get(c"AOSUtilities").ok_or("AOSKit absent de ce Mac")?;
            let appareil: *mut AnyObject = msg_send![ak, currentDevice];
            let lire = |sel: &str| -> Option<String> {
                let o: *mut AnyObject = match sel {
                    "uniqueDeviceIdentifier" => msg_send![appareil, uniqueDeviceIdentifier],
                    "localUserUUID" => msg_send![appareil, localUserUUID],
                    "serialNumber" => msg_send![appareil, serialNumber],
                    _ => msg_send![appareil, serverFriendlyDescription],
                };
                texte(o)
            };
            let dsid = objc2_foundation::NSString::from_str("-2");
            let entetes: *mut AnyObject = msg_send![aos, retrieveOTPHeadersForDSID: &*dsid];
            if entetes.is_null() {
                return Err("macOS n'a pas donné de code d'appareil".to_owned());
            }
            let cle = |k: &str| -> Option<String> {
                let k = objc2_foundation::NSString::from_str(k);
                let v: *mut AnyObject = msg_send![entetes, objectForKey: &*k];
                texte(v)
            };
            Ok(Donnees {
                machine: cle("X-Apple-MD-M").ok_or("identifiant de machine absent")?,
                code: cle("X-Apple-MD").ok_or("code d'appareil absent")?,
                appareil: lire("uniqueDeviceIdentifier").ok_or("identifiant d'appareil absent")?.to_uppercase(),
                utilisateur: lire("localUserUUID").unwrap_or_default().to_uppercase(),
                description: lire("serverFriendlyDescription").unwrap_or_default(),
                serie: lire("serialNumber").unwrap_or_default(),
            })
        })
    }
}

/// Fournisseur des données d'appareil d'isideload, branché sur macOS.
struct DonneesAppareil;

#[async_trait::async_trait]
impl AnisetteProvider for DonneesAppareil {
    async fn get_anisette_data(&self) -> Result<AnisetteDataResponse, Report> {
        #[cfg(target_os = "macos")]
        {
            let d = mac::donnees().map_err(|e| rootcause::report!("{e}"))?;
            Ok(AnisetteDataResponse::Data(isideload::anisette::AnisetteData::new(
                d.machine,
                d.code,
                "17106176".into(),
                d.description,
                d.appareil,
                d.utilisateur,
            ).avec_serie(d.serie)))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(rootcause::report!("connexion par identifiant Apple : seulement sur Mac pour l'instant"))
        }
    }

    async fn get_client_info(&self) -> Result<AnisetteClientInfo, Report> {
        #[cfg(target_os = "macos")]
        {
            let d = mac::donnees().map_err(|e| rootcause::report!("{e}"))?;
            // Comme Xcode : la description de ce Mac, suivie de l'app qui parle (Xcode)
            let base = d.description.split(" <com.apple.AuthKit").next().unwrap_or(&d.description).to_owned();
            Ok(AnisetteClientInfo {
                client_info: format!("{base} <com.apple.AuthKit/1 (com.apple.dt.Xcode/3594.4.19)>"),
                user_agent: "Xcode".into(),
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(rootcause::report!("connexion par identifiant Apple : seulement sur Mac pour l'instant"))
        }
    }

    async fn provision(&mut self, _gs: &Arc<GrandSlam>, _force: bool) -> Result<(), Report> {
        Ok(()) // ce Mac est déjà connu d'Apple
    }
}

/// Données d'appareil exigées par Apple : macOS ne les donne qu'aux apps signées par Apple (akd refuse
/// ios-scrcpy, et ses en-têtes en direct valent 503). Elles viennent donc d'un serveur « anisette » qui tourne
/// sur un vrai Mac (le même qu'iloader) : il ne voit ni l'identifiant, ni le mot de passe, ni la session,
/// qui vont directement chez Apple. L'identité d'appareil obtenue est gardée dans ~/.config/scx/anisette.
/// SCX_ANISETTE=https://… pour en prendre un autre.
fn fournisseur() -> Result<isideload::anisette::remote_v3::RemoteV3AnisetteProvider> {
    let dossier = dirs_config().join("anisette");
    std::fs::create_dir_all(&dossier)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dossier, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(dossier.join("ani_state"), std::fs::Permissions::from_mode(0o600));
    }
    let url = std::env::var("SCX_ANISETTE").unwrap_or_else(|_| isideload::anisette::remote_v3::DEFAULT_ANISETTE_V3_URL.to_owned());
    isideload::anisette::remote_v3::RemoteV3AnisetteProvider::new(
        &url,
        Box::new(isideload::util::fs_storage::FsStorage::new(dossier)),
        "0".to_owned(),
    )
    .map_err(texte_erreur)
}

fn dirs_config() -> std::path::PathBuf {
    let maison = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    std::path::PathBuf::from(maison).join(".config").join("scx")
}

fn generateur() -> AnisetteDataGenerator {
    match fournisseur() {
        Ok(f) => AnisetteDataGenerator::new(Arc::new(RwLock::new(f))),
        Err(_) => AnisetteDataGenerator::new(Arc::new(RwLock::new(DonneesAppareil))),
    }
}

// ---------------------------------------------------------------------------------------------------------
// Session gardée sur le disque

#[derive(Serialize, Deserialize, Clone)]
struct Gardee {
    email: String,
    adsid: String,
    jeton: String,
    duree: u64,
    expire: u64,
    /// Équipe choisie (une personne peut en avoir plusieurs)
    equipe: Option<String>,
}

// Session dans ~/.config/scx/session-apple.json, lisible par la personne seule (comme la clé .p8 et la clé du
// certificat) : pas de trousseau, qui redemandait l'accord à chaque nouvelle version de l'app et n'existe
// pas pareil sous Linux et Windows.
fn fichier_session() -> std::path::PathBuf {
    dirs_config().join("session-apple.json")
}

fn lire_gardee() -> Option<Gardee> {
    if let Some(g) = std::fs::read(fichier_session()).ok().and_then(|o| serde_json::from_slice(&o).ok()) {
        return Some(g);
    }
    // Ancienne session dans le trousseau de macOS : reprise une fois dans le fichier, puis effacée du trousseau
    #[cfg(target_os = "macos")]
    if !dirs_config().join(".trousseau-repris").exists() {
        let _ = std::fs::create_dir_all(dirs_config());
        let _ = std::fs::write(dirs_config().join(".trousseau-repris"), "");
        if let Ok(e) = keyring::Entry::new(TROUSSEAU_SERVICE, TROUSSEAU_COMPTE)
            && let Ok(texte) = e.get_password()
            && let Ok(g) = serde_json::from_str::<Gardee>(&texte)
            && ecrire_gardee(&g).is_ok()
        {
            let _ = e.delete_credential();
            return Some(g);
        }
    }
    None
}

fn ecrire_gardee(g: &Gardee) -> Result<()> {
    let dossier = dirs_config();
    std::fs::create_dir_all(&dossier)?;
    let fichier = fichier_session();
    let provisoire = fichier.with_extension("json.nouveau");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options.open(&provisoire)?;
        std::io::Write::write_all(&mut f, &serde_json::to_vec(g)?)?;
    }
    std::fs::rename(&provisoire, &fichier).context("écriture de la session Apple")
}

/// Oublie la session (déconnexion). Les fichiers de signature restent.
pub fn deconnecter() -> Result<()> {
    match std::fs::remove_file(fichier_session()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(anyhow!("session Apple : {e}")),
    }
}

/// L'identifiant connecté et l'équipe choisie, sans rien demander à Apple.
pub fn etat_local() -> Value {
    match lire_gardee() {
        Some(g) => {
            let maintenant = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
            json!({"connecte": true, "email": g.email, "equipe": g.equipe, "expiree": g.expire > 0 && g.expire < maintenant})
        }
        None => json!({"connecte": false}),
    }
}

/// Ce que la double authentification demande à la personne.
#[derive(Serialize, Clone, Debug)]
pub struct Demande2fa {
    pub erreur: Option<String>,
    pub sms: bool,
    /// Numéros de confiance (masqués par Apple) : (identifiant, numéro)
    pub numeros: Vec<(u32, String)>,
}

/// Sa réponse.
#[derive(Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Reponse2fa {
    Code { code: String },
    Sms { numero: u32 },
    Appareils,
    Annuler,
}

/// Connexion avec le mot de passe (jamais gardé) et la double authentification. `demander` est appelé quand
/// Apple veut un code : il rend ce que la personne a choisi.
pub async fn connecter<F, Fut>(email: &str, mot_de_passe: &str, demander: F) -> Result<Value>
where
    F: Fn(Demande2fa) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Reponse2fa> + Send + 'static,
{
    let mut compte = AppleAccount::builder(email)
        .anisette_provider(fournisseur()?)
        .build()
        .await
        .map_err(texte_erreur)?;
    let demander = Arc::new(demander);
    compte
        .login(mot_de_passe, move |p: TwoFactorCallbackParams| {
            let demander = demander.clone();
            async move {
                let d = Demande2fa {
                    erreur: p.last_error,
                    sms: p.sms,
                    numeros: p.numbers.iter().map(|n| (n.id, n.number_with_dial_code.clone())).collect(),
                };
                Ok(match demander(d).await {
                    Reponse2fa::Code { code } => TwoFactorCallbackResponse::SubmitCode(code),
                    Reponse2fa::Sms { numero } => TwoFactorCallbackResponse::SendSms(numero),
                    Reponse2fa::Appareils => TwoFactorCallbackResponse::SendToDevices,
                    Reponse2fa::Annuler => TwoFactorCallbackResponse::Abort,
                })
            }
        })
        .await
        .map_err(texte_erreur)?;
    let session = DeveloperSession::from_account(&mut compte).await.map_err(texte_erreur)?;
    let (jeton, adsid) = session.jeton_et_adsid();
    let ancienne = lire_gardee().filter(|g| g.email.eq_ignore_ascii_case(email));
    ecrire_gardee(&Gardee {
        email: email.to_owned(),
        adsid,
        jeton: jeton.token,
        duree: jeton.duration,
        expire: jeton.expiry,
        equipe: ancienne.and_then(|g| g.equipe),
    })?;
    Ok(etat_local())
}

/// La session Xcode gardée, prête à servir.
async fn session() -> Result<(DeveloperSession, Gardee)> {
    let g = lire_gardee().ok_or_else(|| anyhow!("pas connecté avec un identifiant Apple"))?;
    let gen_ = generateur();
    let info = gen_.get_client_info().await.map_err(texte_erreur)?;
    // L'annuaire d'Apple (URL bag) échoue parfois une fois (connexion coupée) : un second essai
    let gs = match GrandSlam::new(info.clone(), false, None).await {
        Ok(g) => g,
        Err(_) => {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
            GrandSlam::new(info, false, None).await.map_err(texte_erreur)?
        }
    };
    let jeton = AppToken { token: g.jeton.clone(), duration: g.duree, expiry: g.expire };
    Ok((DeveloperSession::new(jeton, g.adsid.clone(), Arc::new(gs), gen_), g))
}

/// Les équipes du compte, avec l'état de leur abonnement développeur.
pub async fn equipes() -> Result<Value> {
    let (mut s, g) = session().await?;
    let liste: Vec<plist::Dictionary> = s
        .send_dev_request(&isideload::dev::device_type::dev_url("listTeams", DeveloperDeviceType::Any), None, "teams")
        .await
        .map_err(|e| anyhow!("{e}. La session a peut-être expiré : reconnecte-toi."))?;
    let equipes: Vec<Value> = liste.iter().map(|t| equipe_de(t, g.equipe.as_deref())).collect();
    Ok(json!({"email": g.email, "equipes": equipes}))
}

/// Une équipe de « listTeams » pour l'app ; `choisie` : l'identifiant de l'équipe retenue.
fn equipe_de(t: &plist::Dictionary, choisie: Option<&str>) -> Value {
    let texte = |d: &plist::Dictionary, k: &str| d.get(k).and_then(|v| v.as_string()).unwrap_or_default().to_owned();
    // Abonnement payant : une adhésion « active » au programme ; sinon équipe personnelle gratuite
    // (profils de 7 jours, 3 apps, 10 identifiants d'app par semaine).
    let adhesions: Vec<Value> = t
        .get("memberships")
        .and_then(|m| m.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|m| m.as_dictionary())
                .map(|m| json!({"nom": texte(m, "name"), "etat": texte(m, "status"),
                    "expire": m.get("dateExpire").and_then(|d| d.as_date()).map(|d| std::time::SystemTime::from(d).duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs()).unwrap_or(0))}))
                .collect()
        })
        .unwrap_or_default();
    let payant = adhesions.iter().any(|m| m["etat"].as_str().is_some_and(|e| e.eq_ignore_ascii_case("active")));
    json!({"id": texte(t, "teamId"), "nom": texte(t, "name"), "type": texte(t, "type"), "etat": texte(t, "status"),
        "payant": payant, "adhesions": adhesions, "choisie": choisie == Some(texte(t, "teamId").as_str())})
}

/// Choisit l'équipe utilisée ensuite.
pub fn choisir_equipe(id: &str) -> Result<()> {
    let mut g = lire_gardee().ok_or_else(|| anyhow!("pas connecté avec un identifiant Apple"))?;
    g.equipe = Some(id.to_owned());
    ecrire_gardee(&g)
}

async fn session_equipe() -> Result<(DeveloperSession, DeveloperTeam)> {
    let (s, g) = session().await?;
    let id = g.equipe.ok_or_else(|| anyhow!("choisis d'abord l'équipe du compte"))?;
    Ok((s, DeveloperTeam { name: None, team_id: id, r#type: None, status: None }))
}

/// Les certificats de développement iOS de l'équipe ; « local » : sa clé privée est sur ce Mac.
pub async fn certificats() -> Result<Value> {
    let (mut s, equipe) = session_equipe().await?;
    let certs = s.list_ios_certs(&equipe).await.map_err(texte_erreur)?;
    let local = std::fs::read_to_string(dossier_signature().join("certificat.id")).ok().map(|i| i.trim().to_owned());
    let liste: Vec<Value> = certs
        .iter()
        .map(|c| {
            json!({"id": c.certificate_id, "nom": c.name, "machine": c.machine_name, "numero": c.serial_number,
                "etat": c.status,
                "expire": c.expiration_date.map(|d| std::time::SystemTime::from(d).duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs()).unwrap_or(0)),
                "local": local.is_some() && c.certificate_id == local})
        })
        .collect();
    Ok(json!({"certificats": liste, "cle_locale": dossier_signature().join("cle.pem").exists()}))
}

/// Crée le certificat d'ios-scrcpy (clé privée gardée sur ce Mac, 0600). Refuse s'il y en a déjà un ici.
pub async fn creer_certificat() -> Result<Value> {
    let dossier = dossier_signature();
    let fichier_cle = dossier.join("cle.pem");
    if fichier_cle.exists() {
        bail!("ce Mac a déjà un certificat ({}) : rien à créer", dossier.display());
    }
    let (mut s, equipe) = session_equipe().await?;
    std::fs::create_dir_all(&dossier)?;
    #[cfg(unix)]
    std::fs::set_permissions(&dossier, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    let (demande, cle_pem) = crate::creer_demande()?;
    std::fs::write(&fichier_cle, &cle_pem)?;
    #[cfg(unix)]
    std::fs::set_permissions(&fichier_cle, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    let resultat = async {
        let req = s
            .submit_development_csr(&equipe, demande, "ios-scrcpy".into(), DeveloperDeviceType::Ios)
            .await
            .map_err(texte_erreur)?;
        let certs = s.list_ios_certs(&equipe).await.map_err(texte_erreur)?;
        certs
            .into_iter()
            .find(|c| c.certificate_id.as_deref() == Some(&req.cert_request_id))
            .ok_or_else(|| anyhow!("certificat créé mais introuvable chez Apple"))
    }
    .await;
    let cert = match resultat {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&fichier_cle);
            return Err(e);
        }
    };
    let contenu = cert.cert_content.as_ref().context("contenu du certificat absent")?;
    std::fs::write(dossier.join("certificat.der"), AsRef::<[u8]>::as_ref(contenu))?;
    std::fs::write(dossier.join("certificat.id"), cert.certificate_id.clone().unwrap_or_default())?;
    std::fs::write(dossier.join("source"), "identifiant-apple")?;
    Ok(json!({"id": cert.certificate_id, "nom": cert.name}))
}

/// Les iPhones inscrits dans l'équipe.
pub async fn appareils() -> Result<Value> {
    let (mut s, equipe) = session_equipe().await?;
    let liste = s.list_devices(&equipe, DeveloperDeviceType::Ios).await.map_err(texte_erreur)?;
    Ok(json!(liste.iter().map(|d| json!({"nom": d.name, "udid": d.device_number, "etat": d.status})).collect::<Vec<_>>()))
}

/// Inscrit des iPhones (ceux déjà inscrits sont laissés tels quels). Rend le nombre d'ajouts.
pub async fn inscrire(iphones: &[(String, String)]) -> Result<usize> {
    let (mut s, equipe) = session_equipe().await?;
    let deja: Vec<String> = s.list_devices(&equipe, DeveloperDeviceType::Ios).await.map_err(texte_erreur)?.into_iter().map(|d| d.device_number.to_uppercase()).collect();
    let mut ajouts = 0;
    for (udid, nom) in iphones {
        if deja.contains(&udid.to_uppercase()) {
            continue;
        }
        s.add_device(&equipe, nom, udid, DeveloperDeviceType::Ios).await.map_err(texte_erreur)?;
        ajouts += 1;
    }
    Ok(ajouts)
}

/// Profil de WDA de l'équipe (tous ses iPhones, ses certificats), comme Xcode. Identifiant générique
/// d'abord ; une équipe gratuite n'y a pas droit : identifiant exact du testeur de WDA alors.
pub async fn profil_wda() -> Result<Value> {
    let (mut s, equipe) = session_equipe().await?;
    let ids = s.list_app_ids(&equipe, DeveloperDeviceType::Ios).await.map_err(texte_erreur)?;
    let exact = IDENTIFIANT_WDA.trim_end_matches('*').to_owned() + "wda.xctrunner";
    let mut app = ids.app_ids.iter().find(|a| a.identifier == IDENTIFIANT_WDA || a.identifier == exact).cloned();
    if app.is_none() {
        app = match s.add_app_id(&equipe, "ios-scrcpy WDA", IDENTIFIANT_WDA, DeveloperDeviceType::Ios).await {
            Ok(a) => Some(a),
            Err(_) => Some(s.add_app_id(&equipe, "ios-scrcpy WDA", &exact, DeveloperDeviceType::Ios).await.map_err(texte_erreur)?),
        };
    }
    let app = app.expect("identifiant d'app");
    let profil = s.download_team_provisioning_profile(&equipe, &app, DeveloperDeviceType::Ios).await.map_err(texte_erreur)?;
    let dossier = dossier_signature();
    std::fs::create_dir_all(&dossier)?;
    std::fs::write(dossier.join("wda.mobileprovision"), AsRef::<[u8]>::as_ref(&profil.encoded_profile))?;
    Ok(json!({"nom": profil.name, "identifiant": app.identifier, "uuid": profil.uuid,
        "expire": std::time::SystemTime::from(profil.date_expire).duration_since(std::time::UNIX_EPOCH).map(|x| x.as_secs()).unwrap_or(0)}))
}

#[cfg(test)]
mod essais {
    use super::*;

    fn equipes_factices() -> Vec<plist::Dictionary> {
        let chemin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../essais/donnees/apple/equipes.plist");
        let v: plist::Value = plist::from_file(chemin).unwrap();
        v.into_array().unwrap().into_iter().map(|e| e.into_dictionary().unwrap()).collect()
    }

    #[test]
    fn equipes_payante_ou_gratuite() {
        let e = equipes_factices();
        let payante = equipe_de(&e[0], Some("FAUXTEAM01"));
        assert_eq!(payante["id"], "FAUXTEAM01");
        assert_eq!(payante["nom"], "Équipe payante (fausse)");
        assert_eq!((payante["payant"].clone(), payante["choisie"].clone()), (json!(true), json!(true)), "adhésion « Active » (casse ignorée)");
        assert_eq!(payante["adhesions"][0]["expire"], 1811808000, "date d'expiration en secondes UNIX");
        let gratuite = equipe_de(&e[1], Some("FAUXTEAM01"));
        assert_eq!((gratuite["payant"].clone(), gratuite["choisie"].clone()), (json!(false), json!(false)));
        assert_eq!(gratuite["adhesions"][0]["expire"], Value::Null);
        let nue = equipe_de(&e[2], None);
        assert_eq!((nue["payant"].clone(), nue["adhesions"].clone(), nue["type"].clone()), (json!(false), json!([]), json!("")));
        assert_eq!(nue["choisie"], false, "aucune équipe choisie");
    }

    #[test]
    fn reponse_2fa_envoyee_par_l_app() {
        // Les objets construits par app.js (repondre2fa)
        let lire = |v: Value| serde_json::from_value::<Reponse2fa>(v).unwrap();
        assert!(matches!(lire(json!({"type": "code", "code": "123456"})), Reponse2fa::Code { code } if code == "123456"));
        assert!(matches!(lire(json!({"type": "sms", "numero": 2})), Reponse2fa::Sms { numero: 2 }));
        assert!(matches!(lire(json!({"type": "appareils"})), Reponse2fa::Appareils));
        assert!(matches!(lire(json!({"type": "annuler"})), Reponse2fa::Annuler));
        assert!(serde_json::from_value::<Reponse2fa>(json!({"type": "code"})).is_err(), "code manquant");
        assert!(serde_json::from_value::<Reponse2fa>(json!({"type": "sms", "numero": -1})).is_err());
        let d = serde_json::to_value(Demande2fa { erreur: None, sms: true, numeros: vec![(1, "+33 •• •• •• 42".into())] }).unwrap();
        assert_eq!(d, json!({"erreur": null, "sms": true, "numeros": [[1, "+33 •• •• •• 42"]]}));
    }

    #[test]
    fn erreurs_de_connexion_lisibles() {
        let texte = |r: Report| texte_erreur(r).to_string();
        assert_eq!(texte(rootcause::report!("Auth error -20101: Your Apple ID or password was incorrect.")), "identifiant ou mot de passe incorrect");
        assert_eq!(texte(rootcause::report!("Auth error -20209: This Apple ID has been locked")), "compte Apple verrouillé : déverrouille-le sur iforgot.apple.com");
        assert_eq!(texte(rootcause::report!("Auth error -22421: too many")), "trop d'essais : attends un peu avant de réessayer");
        assert_eq!(texte(rootcause::report!("Auth error -99999: inattendu")), "Apple refuse : -99999: inattendu");
        let simple = texte(rootcause::report!("délai dépassé"));
        assert!(simple.contains("délai dépassé"), "{simple}");
    }

    /// Sans identifiant : données d'appareil de ce Mac et premier échange avec Apple (liste des services).
    #[tokio::test]
    #[ignore]
    async fn appareil_et_apple() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let g = super::generateur();
        let info = g.get_client_info().await.expect("infos client");
        println!("client : {}", info.client_info);
        let gs = super::GrandSlam::new(info, false, None).await.expect("Apple répond");
        let mut g2 = g.clone();
        let d = g2.get_anisette_data(std::sync::Arc::new(gs)).await.expect("données d'appareil");
        println!("en-têtes d'appareil : {}", d.get_headers().len());
    }

    /// Première requête de connexion avec une adresse factice : Apple doit répondre « compte inconnu », pas 503.
    #[tokio::test]
    #[ignore]
    async fn premiere_requete() {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let r = super::connecter("essai-ios-scrcpy@example.invalid", "x", |_| async { super::Reponse2fa::Annuler }).await;
        println!("résultat : {}", match r { Ok(_) => "connecté ?!".into(), Err(e) => format!("{e:#}").replace('\n', " | ") });
    }
}

//! Parler à Apple par l'API App Store Connect (clé .p8, jeton ES256) : iPhones inscrits et leur traitement,
//! inscription, certificats et profils. Aucune donnée secrète n'est écrite ailleurs ni affichée.

use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub mod identifiant;
pub mod magasin;
#[cfg(test)]
mod essais;

const API: &str = "https://api.appstoreconnect.apple.com";
/// Limite d'Apple : 100 iPhones par an et par compte développeur.
pub const LIMITE_IPHONES: usize = 100;

/// Où trouver la clé d'API : ~/.config/scx/apple.json.
#[derive(Serialize, Deserialize, Clone)]
pub struct Config {
    /// Identifiant de la clé (10 caractères, dans le nom AuthKey_XXXX.p8)
    pub cle_id: String,
    /// Émetteur (UUID affiché dans App Store Connect › Utilisateurs › Clés)
    pub emetteur: String,
    /// Chemin du fichier .p8 (il reste où il est)
    pub fichier_cle: PathBuf,
}

impl Config {
    pub fn chemin() -> PathBuf {
        PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/scx/apple.json")
    }

    pub fn lire() -> Result<Config> {
        let chemin = Self::chemin();
        let octets = std::fs::read(&chemin)
            .with_context(|| format!("pas de compte Apple configuré ({}) : lance « scx apple configurer »", chemin.display()))?;
        let mut c: Config = serde_json::from_slice(&octets)?;
        // Clé restée ailleurs (Documents, Bureau…) : macOS redemande l'accès à ce dossier à chaque nouvelle
        // version de l'app. Copiée une fois à côté de la config (lisible par toi seul), l'original reste.
        let dossier = chemin.parent().unwrap().to_path_buf();
        if !c.fichier_cle.starts_with(&dossier) {
            if let (Ok(cle), Some(nom)) = (std::fs::read(&c.fichier_cle), c.fichier_cle.file_name()) {
                let copie = dossier.join(nom);
                if std::fs::write(&copie, &cle).is_ok() {
                    #[cfg(unix)]
                    let _ = std::fs::set_permissions(&copie, std::os::unix::fs::PermissionsExt::from_mode(0o600));
                    c.fichier_cle = copie;
                    let _ = c.ecrire();
                }
            }
        }
        Ok(c)
    }

    pub fn ecrire(&self) -> Result<()> {
        let chemin = Self::chemin();
        std::fs::create_dir_all(chemin.parent().unwrap())?;
        std::fs::write(&chemin, serde_json::to_vec_pretty(self)?)?;
        #[cfg(unix)]
        std::fs::set_permissions(&chemin, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        Ok(())
    }
}

/// Un iPhone inscrit au compte.
#[derive(Debug, Clone, Serialize)]
pub struct Appareil {
    pub id: String,
    pub nom: String,
    pub udid: String,
    /// ENABLED, DISABLED, ou PROCESSING (Apple ne l'a pas encore traité : il ne peut pas encore être signé)
    pub etat: String,
    pub classe: String,
    pub ajoute: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Certificat {
    pub id: String,
    pub nom: String,
    pub type_: String,
    pub expire: String,
    pub numero: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Profil {
    pub id: String,
    pub nom: String,
    pub etat: String,
    pub expire: String,
    pub uuid: String,
}

pub struct Apple {
    config: Config,
    cle: EcdsaKeyPair,
    http: reqwest::Client,
    jeton: Mutex<Option<(String, u64)>>,
}

fn maintenant() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// Lit une clé PKCS#8 en PEM (le .p8 d'Apple).
fn lire_cle(chemin: &Path) -> Result<EcdsaKeyPair> {
    let texte = std::fs::read_to_string(chemin).with_context(|| format!("clé illisible : {}", chemin.display()))?;
    let corps: String = texte.lines().filter(|l| !l.starts_with("-----")).collect();
    let der = STANDARD.decode(corps.trim()).context("clé .p8 : base64 invalide")?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der, &SystemRandom::new())
        .map_err(|_| anyhow!("clé .p8 refusée (attendu : clé EC P-256 d'App Store Connect)"))
}

fn texte(v: &Value, chemin: &str) -> String {
    v.pointer(chemin).and_then(|x| x.as_str()).unwrap_or_default().to_owned()
}

/// Ce qu'Apple dit d'une erreur : le détail de sa première erreur JSON, sinon le début de la réponse.
fn detail_erreur(texte: &str) -> String {
    serde_json::from_str::<Value>(texte)
        .ok()
        .and_then(|v| v.pointer("/errors/0/detail").and_then(|d| d.as_str()).map(str::to_owned))
        .unwrap_or_else(|| texte.chars().take(200).collect())
}

/// Chemin de la page suivante d'une liste (lien absolu d'Apple ramené à un chemin).
fn page_suivante(page: &Value) -> Option<String> {
    page.pointer("/links/next").and_then(|n| n.as_str()).map(|n| n.trim_start_matches(API).to_owned())
}

fn certificat_de(v: &Value) -> Certificat {
    Certificat {
        id: texte(v, "/id"),
        nom: texte(v, "/attributes/name"),
        type_: texte(v, "/attributes/certificateType"),
        expire: texte(v, "/attributes/expirationDate"),
        numero: texte(v, "/attributes/serialNumber"),
    }
}

fn profil_de(v: &Value) -> Profil {
    Profil {
        id: texte(v, "/id"),
        nom: texte(v, "/attributes/name"),
        etat: texte(v, "/attributes/profileState"),
        expire: texte(v, "/attributes/expirationDate"),
        uuid: texte(v, "/attributes/uuid"),
    }
}

/// Une date d'Apple : « 2026-11-30T00:00:00.000+0000 » (décalage sans deux-points, refusé par RFC 3339), ou RFC 3339.
fn date_apple(texte: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(texte)
        .or_else(|_| chrono::DateTime::parse_from_str(texte, "%Y-%m-%dT%H:%M:%S%.f%z"))
        .ok()
        .map(|d| d.with_timezone(&chrono::Utc))
}

/// Profils expirés ou invalides et certificats expirés parmi des listes d'Apple ; `avant` (AAAA-MM-JJ) : aussi
/// ce qui expire avant cette date, sinon avant `maintenant`.
fn perimes_parmi(
    profils: &[Value],
    certificats: &[Value],
    avant: Option<&str>,
    maintenant: chrono::DateTime<chrono::Utc>,
) -> Result<(Vec<Profil>, Vec<Certificat>)> {
    let limite = match avant {
        Some(d) => chrono::DateTime::parse_from_rfc3339(&format!("{d}T00:00:00Z")).context("date AAAA-MM-JJ")?.with_timezone(&chrono::Utc),
        None => maintenant,
    };
    let passe = |d: &str| date_apple(d).is_some_and(|d| d < limite);
    let profils = profils.iter().map(profil_de).filter(|p| p.etat != "ACTIVE" || passe(&p.expire)).collect();
    let certificats = certificats.iter().map(certificat_de).filter(|c| passe(&c.expire)).collect();
    Ok((profils, certificats))
}

/// Corps de la demande d'un profil de WDA : les iPhones actifs seulement (Apple refuse les autres). Rend aussi
/// leur nombre.
fn demande_profil_wda(nom: &str, app: &str, certificat: &str, appareils: &[Appareil]) -> (Value, usize) {
    let iphones: Vec<Value> =
        appareils.iter().filter(|a| a.etat == "ENABLED").map(|a| json!({"type": "devices", "id": a.id})).collect();
    let nombre = iphones.len();
    let corps = json!({"data": {"type": "profiles",
        "attributes": {"name": nom, "profileType": "IOS_APP_DEVELOPMENT"},
        "relationships": {
            "bundleId": {"data": {"type": "bundleIds", "id": app}},
            "certificates": {"data": [{"type": "certificates", "id": certificat.trim()}]},
            "devices": {"data": iphones},
        }}});
    (corps, nombre)
}

impl Apple {
    pub fn nouveau(config: Config) -> Result<Apple> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let cle = lire_cle(&config.fichier_cle)?;
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("scx")
            .build()?;
        Ok(Apple { config, cle, http, jeton: Mutex::new(None) })
    }

    pub fn depuis_config() -> Result<Apple> {
        Apple::nouveau(Config::lire()?)
    }

    /// Jeton ES256 valable 20 min, refait 2 min avant la fin.
    fn jeton(&self) -> Result<String> {
        let mut cache = self.jeton.lock().unwrap();
        if let Some((j, fin)) = cache.as_ref()
            && maintenant() + 120 < *fin
        {
            return Ok(j.clone());
        }
        let debut = maintenant();
        let fin = debut + 1200;
        let tete = URL_SAFE_NO_PAD.encode(json!({"alg": "ES256", "kid": self.config.cle_id, "typ": "JWT"}).to_string());
        let corps = URL_SAFE_NO_PAD.encode(
            json!({"iss": self.config.emetteur, "iat": debut, "exp": fin, "aud": "appstoreconnect-v1"}).to_string(),
        );
        let a_signer = format!("{tete}.{corps}");
        let signature = self
            .cle
            .sign(&SystemRandom::new(), a_signer.as_bytes())
            .map_err(|_| anyhow!("signature du jeton impossible"))?;
        let jeton = format!("{a_signer}.{}", URL_SAFE_NO_PAD.encode(signature.as_ref()));
        *cache = Some((jeton.clone(), fin));
        Ok(jeton)
    }

    async fn appel(&self, methode: reqwest::Method, chemin: &str, corps: Option<Value>) -> Result<Value> {
        let mut requete = self.http.request(methode.clone(), format!("{API}{chemin}")).bearer_auth(self.jeton()?);
        if let Some(c) = corps {
            requete = requete.json(&c);
        }
        let reponse = requete.send().await.context("Apple injoignable")?;
        let code = reponse.status();
        let texte = reponse.text().await.unwrap_or_default();
        if !code.is_success() {
            bail!("Apple : HTTP {} : {}", code.as_u16(), detail_erreur(&texte));
        }
        Ok(if texte.trim().is_empty() { Value::Null } else { serde_json::from_str(&texte)? })
    }

    /// Toutes les pages d'une liste.
    async fn tout(&self, chemin: &str) -> Result<Vec<Value>> {
        let mut sortie = Vec::new();
        let mut suivant = Some(chemin.to_owned());
        while let Some(c) = suivant.take() {
            let page = self.appel(reqwest::Method::GET, &c, None).await?;
            sortie.extend(page.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default());
            suivant = page_suivante(&page);
        }
        Ok(sortie)
    }

    fn appareil_de(v: &Value) -> Appareil {
        Appareil {
            id: texte(v, "/id"),
            nom: texte(v, "/attributes/name"),
            udid: texte(v, "/attributes/udid"),
            etat: texte(v, "/attributes/status"),
            classe: texte(v, "/attributes/deviceClass"),
            ajoute: texte(v, "/attributes/addedDate"),
        }
    }

    /// Les iPhones (et autres appareils iOS) inscrits au compte.
    pub async fn appareils(&self) -> Result<Vec<Appareil>> {
        Ok(self.tout("/v1/devices?limit=200&filter[platform]=IOS").await?.iter().map(Self::appareil_de).collect())
    }

    pub async fn appareil(&self, udid: &str) -> Result<Option<Appareil>> {
        let liste = self.tout(&format!("/v1/devices?filter[udid]={udid}")).await?;
        Ok(liste.iter().map(Self::appareil_de).find(|a| a.udid.eq_ignore_ascii_case(udid)))
    }

    /// Inscrit un iPhone au compte (ou rend celui déjà inscrit). Apple le met « en traitement » d'abord.
    pub async fn inscrire(&self, udid: &str, nom: &str) -> Result<Appareil> {
        if let Some(a) = self.appareil(udid).await? {
            return Ok(a);
        }
        let reponse = self
            .appel(
                reqwest::Method::POST,
                "/v1/devices",
                Some(json!({"data": {"type": "devices", "attributes": {"name": nom, "udid": udid, "platform": "IOS"}}})),
            )
            .await?;
        Ok(Self::appareil_de(&reponse["data"]))
    }

    /// Identifiant de l'équipe (ex. ABCDE12345), lu sur un identifiant d'app du compte.
    pub async fn equipe(&self) -> Result<Option<String>> {
        let page = self.appel(reqwest::Method::GET, "/v1/bundleIds?limit=1", None).await?;
        Ok(page.pointer("/data/0/attributes/seedId").and_then(|v| v.as_str()).map(str::to_owned))
    }

    pub async fn certificats(&self) -> Result<Vec<Certificat>> {
        let liste = self.tout("/v1/certificates?limit=200&filter[certificateType]=DEVELOPMENT,IOS_DEVELOPMENT").await?;
        Ok(liste.iter().map(certificat_de).collect())
    }

    pub async fn profils(&self) -> Result<Vec<Profil>> {
        let liste = self.tout("/v1/profiles?limit=200&filter[profileType]=IOS_APP_DEVELOPMENT").await?;
        Ok(liste.iter().map(profil_de).collect())
    }
}

/// Dossier de la signature de scx : clé privée (accès réservé), certificat, profil.
pub fn dossier_signature() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/scx/signature")
}

/// Début du nom des profils de WDA faits par scx (suivi de la date : « scx WDA 20261209-2240 »).
pub const PROFIL_WDA: &str = "scx WDA";
/// Identifiant d'app (générique) couvert par le profil de WDA.
pub const IDENTIFIANT_WDA: &str = "com.nunosint.iphonecontrol.*";

/// L'app du tunnel (wda/tunnel) et son extension. Le droit « Network Extension » exige des identifiants exacts : le
/// générique de WDA ne peut pas l'avoir.
pub const IDENTIFIANT_TUNNEL: &str = "com.nunosint.iphonecontrol.tunnel";
pub const IDENTIFIANT_EXTENSION: &str = "com.nunosint.iphonecontrol.tunnel.extension";
/// Leurs profils, dans le dossier de signature.
pub const PROFILS_TUNNEL: [(&str, &str); 2] = [(IDENTIFIANT_TUNNEL, "tunnel.mobileprovision"), (IDENTIFIANT_EXTENSION, "tunnel-extension.mobileprovision")];

/// Clé RSA 2048 et demande de certificat (CSR) : ce qu'Apple attend pour un certificat de développement.
pub(crate) fn creer_demande() -> Result<(String, String)> {
    use rsa::pkcs8::{EncodePrivateKey, LineEnding};
    let cle = rsa::RsaPrivateKey::new(&mut rand::rngs::OsRng, 2048).context("clé RSA")?;
    let pkcs8_pem = cle.to_pkcs8_pem(LineEnding::LF)?.to_string();
    let der = cle.to_pkcs8_der()?;
    let paire = rcgen::KeyPair::from_pkcs8_der_and_sign_algo(&der.as_bytes().into(), &rcgen::PKCS_RSA_SHA256)?;
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(rcgen::DnType::CommonName, "scx");
    let demande = params.serialize_request(&paire)?;
    Ok((demande.pem()?, pkcs8_pem))
}

impl Apple {
    /// Crée le certificat « Apple Development » de scx et range sa clé privée (0600). Refuse s'il existe déjà.
    /// Supprime un profil chez Apple. Les apps signées avec lui ne se lancent plus sur les iPhones.
    pub async fn supprimer_profil(&self, id: &str) -> Result<()> {
        self.appel(reqwest::Method::DELETE, &format!("/v1/profiles/{id}"), None).await.map(|_| ())
    }

    /// Révoque un certificat chez Apple (ses profils deviennent invalides). Si c'est celui d'ios-scrcpy,
    /// sa clé locale est mise de côté : il faudra en créer un nouveau pour signer.
    pub async fn revoquer_certificat(&self, id: &str) -> Result<()> {
        self.appel(reqwest::Method::DELETE, &format!("/v1/certificates/{id}"), None).await?;
        let dossier = dossier_signature();
        if std::fs::read_to_string(dossier.join("certificat.id")).is_ok_and(|i| i.trim() == id) {
            let date = chrono::Local::now().format("%Y%m%d-%H%M%S");
            std::fs::rename(&dossier, dossier.with_file_name(format!("signature.revoquee-{date}")))?;
        }
        Ok(())
    }

    /// Profils (tous types) expirés ou invalides, et certificats (tous types) dont la date est passée.
    /// `avant` (AAAA-MM-JJ) : prend aussi ce qui expire avant cette date.
    pub async fn perimes(&self, avant: Option<&str>) -> Result<(Vec<Profil>, Vec<Certificat>)> {
        // date vérifiée avant d'appeler Apple
        perimes_parmi(&[], &[], avant, chrono::Utc::now())?;
        let profils = self.tout("/v1/profiles?limit=200").await?;
        let certificats = self.tout("/v1/certificates?limit=200").await?;
        perimes_parmi(&profils, &certificats, avant, chrono::Utc::now())
    }

    /// Identifiant du certificat d'ios-scrcpy sur cette machine, s'il existe.
    pub fn certificat_local() -> Option<String> {
        std::fs::read_to_string(dossier_signature().join("certificat.id")).ok().map(|i| i.trim().to_owned())
    }

    /// Active ou désactive un iPhone dans le compte (un iPhone désactivé compte toujours dans la limite annuelle).
    pub async fn regler_appareil(&self, id: &str, actif: bool) -> Result<()> {
        let corps = json!({"data": {"type": "devices", "id": id, "attributes": {"status": if actif { "ENABLED" } else { "DISABLED" }}}});
        self.appel(reqwest::Method::PATCH, &format!("/v1/devices/{id}"), Some(corps)).await.map(|_| ())
    }

    pub async fn creer_certificat(&self) -> Result<Certificat> {
        let dossier = dossier_signature();
        let fichier_cle = dossier.join("cle.pem");
        if fichier_cle.exists() {
            bail!("scx a déjà un certificat ({}) : rien à créer", dossier.display());
        }
        std::fs::create_dir_all(&dossier)?;
        #[cfg(unix)]
        std::fs::set_permissions(&dossier, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let (demande, cle_pem) = creer_demande()?;
        // La clé est écrite avant l'appel : si Apple crée le certificat, on ne la perd pas.
        std::fs::write(&fichier_cle, &cle_pem)?;
        #[cfg(unix)]
        std::fs::set_permissions(&fichier_cle, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        let reponse = self
            .appel(
                reqwest::Method::POST,
                "/v1/certificates",
                Some(json!({"data": {"type": "certificates",
                    "attributes": {"certificateType": "DEVELOPMENT", "csrContent": demande}}})),
            )
            .await;
        let reponse = match reponse {
            Ok(r) => r,
            Err(e) => {
                let _ = std::fs::remove_file(&fichier_cle);
                return Err(e);
            }
        };
        let v = &reponse["data"];
        let contenu = STANDARD.decode(texte(v, "/attributes/certificateContent")).context("certificat illisible")?;
        std::fs::write(dossier.join("certificat.der"), &contenu)?;
        std::fs::write(dossier.join("certificat.id"), texte(v, "/id"))?;
        Ok(certificat_de(v))
    }

    /// L'identifiant interne Apple d'un identifiant d'app (ex. com.nunosint.iphonecontrol.*).
    pub async fn identifiant_app(&self, identifiant: &str) -> Result<String> {
        let liste = self.tout(&format!("/v1/bundleIds?filter[identifier]={identifiant}&limit=200")).await?;
        liste
            .iter()
            .find(|v| texte(v, "/attributes/identifier") == identifiant)
            .map(|v| texte(v, "/id"))
            .ok_or_else(|| anyhow!("identifiant d'app {identifiant} absent du compte"))
    }

    /// Nouveau profil de WDA : tous les iPhones actifs, le certificat de scx. Un profil ne se modifie pas, on en
    /// crée un daté. Les anciens restent chez Apple : les supprimer pourrait faire refuser le WDA déjà installé
    /// sur les autres iPhones à leur prochaine vérification en ligne.
    pub async fn refaire_profil_wda(&self) -> Result<(Profil, usize)> {
        let dossier = dossier_signature();
        let certificat = std::fs::read_to_string(dossier.join("certificat.id"))
            .context("pas de certificat scx : lance d'abord « scx apple certificat »")?;
        let app = self.identifiant_app(IDENTIFIANT_WDA).await?;
        let nom = format!("{PROFIL_WDA} {}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
        let (corps, nombre) = demande_profil_wda(&nom, &app, &certificat, &self.appareils().await?);
        let reponse = self.appel(reqwest::Method::POST, "/v1/profiles", Some(corps)).await?;
        let v = &reponse["data"];
        let contenu = STANDARD.decode(texte(v, "/attributes/profileContent")).context("profil illisible")?;
        std::fs::write(dossier.join("wda.mobileprovision"), &contenu)?;
        Ok((profil_de(v), nombre))
    }

    /// L'identifiant exact d'une app, avec le droit de faire un tunnel ; créé s'il n'existe pas. Rend son id Apple.
    async fn assurer_identifiant_tunnel(&self, identifiant: &str) -> Result<String> {
        let liste = self.tout(&format!("/v1/bundleIds?filter[identifier]={identifiant}&limit=200")).await?;
        // Apple rend aussi les identifiants qui commencent pareil
        let id = match liste.iter().find(|v| texte(v, "/attributes/identifier") == identifiant) {
            Some(v) => texte(v, "/id"),
            None => {
                let nom = if identifiant.ends_with(".extension") { "ios-scrcpy tunnel extension" } else { "ios-scrcpy tunnel" };
                let corps = json!({"data": {"type": "bundleIds", "attributes": {"identifier": identifiant, "name": nom, "platform": "IOS"}}});
                texte(&self.appel(reqwest::Method::POST, "/v1/bundleIds", Some(corps)).await?["data"], "/id")
            }
        };
        let droits = self.tout(&format!("/v1/bundleIds/{id}/bundleIdCapabilities")).await?;
        if !droits.iter().any(|d| texte(d, "/attributes/capabilityType") == "NETWORK_EXTENSIONS") {
            let corps = json!({"data": {"type": "bundleIdCapabilities", "attributes": {"capabilityType": "NETWORK_EXTENSIONS"},
                "relationships": {"bundleId": {"data": {"type": "bundleIds", "id": id}}}}});
            self.appel(reqwest::Method::POST, "/v1/bundleIdCapabilities", Some(corps)).await.context("droit « Network Extensions »")?;
        }
        Ok(id)
    }

    /// Les deux profils du tunnel (l'app et son extension) : tous les iPhones actifs, le certificat de scx. Comme pour
    /// WDA, les anciens restent chez Apple.
    pub async fn refaire_profils_tunnel(&self) -> Result<usize> {
        let dossier = dossier_signature();
        let certificat = std::fs::read_to_string(dossier.join("certificat.id"))
            .context("pas de certificat scx : lance d'abord « scx apple certificat »")?;
        let appareils = self.appareils().await?;
        let date = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let (mut nombre, mut faits) = (0, Vec::new());
        for (identifiant, fichier) in PROFILS_TUNNEL {
            let app = self.assurer_identifiant_tunnel(identifiant).await?;
            let nom = format!("scx tunnel {}{date}", if identifiant == IDENTIFIANT_EXTENSION { "extension " } else { "" });
            let (corps, n) = demande_profil_wda(&nom, &app, &certificat, &appareils);
            let reponse = self.appel(reqwest::Method::POST, "/v1/profiles", Some(corps)).await?;
            let contenu = STANDARD.decode(texte(&reponse["data"], "/attributes/profileContent")).context("profil illisible")?;
            faits.push((dossier.join(fichier), contenu));
            nombre = n;
        }
        // écrits ensemble : jamais un profil neuf à côté d'un ancien
        for (f, contenu) in faits {
            std::fs::write(f, contenu)?;
        }
        Ok(nombre)
    }
}

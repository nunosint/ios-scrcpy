//! WDA installé tout seul quand il manque (comme `verifier_wda_installe` de la V1) : depuis le WDA signé
//! (--ipa-wda, $IOS_SCRCPY_WDA_IPA, ~/.config/ios-scrcpy/wda.ipa, ~/.local/share/scx/wda.ipa), après avoir lu son
//! profil de signature. iOS refuse une app signée pour d'autres iPhones : on le dit clairement au lieu d'un
//! « WDA ne répond pas » 90 s plus tard.

use crate::memoire;
use crate::session::{chemin_maison, dossier_config, journal};
use anyhow::{Context, Result, anyhow, bail};
use idevice::provider::IdeviceProvider;
use serde_json::json;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Le profil de signature embarqué dans une ipa.
#[derive(Debug, Clone, PartialEq)]
pub struct Profil {
    /// UDID autorisés (ProvisionedDevices)
    pub appareils: Vec<String>,
    /// profil d'entreprise : tous les appareils (ProvisionsAllDevices)
    pub tous: bool,
    pub fin: Option<SystemTime>,
}

/// Le WDA signé à installer : --ipa-wda, $IOS_SCRCPY_WDA_IPA, ~/.config/ios-scrcpy/wda.ipa (celui de la V1), puis
/// ~/.local/share/scx/wda.ipa (celui que l'app range).
pub fn ipa_wda(option: Option<&str>) -> Option<PathBuf> {
    let env = std::env::var("IOS_SCRCPY_WDA_IPA").ok().filter(|v| !v.is_empty());
    let config = dossier_config().join("wda.ipa");
    let scx = chemin_maison("~/.local/share/scx/wda.ipa");
    [option.map(chemin_maison), env.as_deref().map(chemin_maison), Some(config), Some(scx)].into_iter().flatten().find(|p| p.is_file())
}

/// Le profil d'un fichier .mobileprovision : un plist signé (CMS) dont le XML se lit tel quel au milieu, sans outil
/// d'Apple (marche sous Linux). None si illisible.
pub fn profil_de_mobileprovision(brut: &[u8]) -> Option<Profil> {
    let debut = brut.windows(5).position(|w| w == b"<?xml")?;
    let fin = brut.windows(8).rposition(|w| w == b"</plist>")? + 8;
    let v: plist::Value = plist::from_bytes(brut.get(debut..fin)?).ok()?;
    let d = v.as_dictionary()?;
    Some(Profil {
        appareils: d
            .get("ProvisionedDevices")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|u| u.as_string().map(str::to_owned)).collect())
            .unwrap_or_default(),
        tous: d.get("ProvisionsAllDevices").and_then(|x| x.as_boolean()).unwrap_or(false),
        fin: d.get("ExpirationDate").and_then(|x| x.as_date()).map(SystemTime::from),
    })
}

/// Le profil de signature d'une ipa (Payload/X.app/embedded.mobileprovision). None si illisible.
pub fn profil_ipa(ipa: &Path) -> Option<Profil> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(ipa).ok()?).ok()?;
    let nom = archive
        .file_names()
        .find(|n| n.starts_with("Payload/") && n.matches('/').count() == 2 && n.ends_with("/embedded.mobileprovision"))?
        .to_owned();
    let mut brut = Vec::new();
    archive.by_name(&nom).ok()?.read_to_end(&mut brut).ok()?;
    profil_de_mobileprovision(&brut)
}

/// Cet iPhone peut-il recevoir cette ipa ? Sinon, le message de la V1.
pub fn verifier_profil(p: &Profil, udid: &str, ipa: &Path, maintenant: SystemTime) -> Result<()> {
    if !p.tous && !p.appareils.iter().any(|u| u == udid) {
        bail!(
            "Cet iPhone n'est pas signé : son UDID {udid} n'est pas dans le profil de WDA ({}, {} iPhones). Inscris-le dans le compte \
             Apple développeur, régénère le profil puis re-signe WDA, et remplace ce fichier.",
            ipa.display(),
            p.appareils.len()
        );
    }
    if let Some(fin) = p.fin
        && fin < maintenant
    {
        let date = chrono::DateTime::<chrono::Utc>::from(fin).format("%d/%m/%Y");
        bail!("Le profil de signature de WDA a expiré le {date} ({}) : re-signe WDA.", ipa.display());
    }
    Ok(())
}

pub fn message_absent(udid: &str) -> String {
    format!(
        "WDA n'est pas installé sur cet iPhone ({udid}). Installe un WDA signé pour lui (ios-scrcpy -u {udid} --installer WDA.ipa), \
         ou range-le dans {} pour qu'il s'installe tout seul.",
        dossier_config().join("wda.ipa").display()
    )
}

/// Le refus d'iOS d'installer une app signée pour d'autres iPhones (ou d'un profil expiré), en clair.
pub fn message_refus(udid: &str, detail: &str) -> Option<String> {
    let bas = detail.to_lowercase();
    let n = detail.chars().count();
    let fin: String = detail.chars().skip(n.saturating_sub(200)).collect();
    if bas.contains("0xe8008018") || bas.contains("no longer valid") {
        return Some(format!(
            "iOS refuse WDA : le certificat qui l'a signé est révoqué. Re-signe WDA avec le certificat du compte \
             (scx apple signer-wda --sortie wda.ipa) et remplace ~/.config/ios-scrcpy/wda.ipa. Détail : {fin}"
        ));
    }
    if !["applicationverificationfailed", "provision", "0xe8008015", "0xe800801c"].iter().any(|m| bas.contains(m)) {
        return None;
    }
    Some(format!(
        "iOS refuse WDA sur cet iPhone ({udid}) : il n'est pas dans le profil de signature, ou le profil a expiré. Inscris-le \
         dans le compte Apple développeur puis re-signe WDA. Détail : {fin}"
    ))
}

/// Mise à jour automatique de WDA sur les iPhones de la ferme (réglage « wda_maj_auto » de sa config, que la ferme
/// passe aux sessions dans SCX_FERME_CONFIG ; relu à chaque lancement de WDA). Oui sans ferme ou sans réglage.
pub fn maj_auto() -> bool {
    maj_auto_de(std::env::var_os("SCX_FERME_CONFIG").map(PathBuf::from).as_deref())
}

/// La config de la ferme qui a lancé cette session (SCX_FERME_CONFIG), relue à chaque appel.
pub fn config_ferme() -> Option<serde_json::Value> {
    let f = std::env::var_os("SCX_FERME_CONFIG")?;
    serde_json::from_slice(&std::fs::read(f).ok()?).ok()
}

pub fn maj_auto_de(config: Option<&Path>) -> bool {
    config
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|t| serde_json::from_slice::<serde_json::Value>(&t).ok())
        .and_then(|c| c.get("wda_maj_auto").and_then(|v| v.as_bool()))
        .unwrap_or(true)
}

/// Échec d'une mise à jour sur place qui demande de désinstaller d'abord (autre équipe, identifiant d'app changé).
/// Toute autre erreur (signature ou profil refusés…) garde l'ancien WDA : un iPhone n'est jamais laissé sans WDA
/// à cause d'un nouveau WDA mal signé.
pub fn faut_desinstaller(detail: &str) -> bool {
    let bas = detail.to_lowercase();
    bas.contains("mismatch") || bas.contains("upgrade")
}

/// Un seul iPhone mis à jour à la fois sur cette machine (les sessions sont des programmes séparés).
pub fn verrou_maj() -> PathBuf {
    chemin_maison("~/.local/share/scx/maj-app.verrou")
}

/// Vrai si la place est prise ; un verrou de plus de 5 min est celui d'une session coupée en route.
pub fn prendre_verrou_maj() -> bool {
    let f = verrou_maj();
    if std::fs::metadata(&f).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|d| d.as_secs() > 300)) {
        let _ = std::fs::remove_file(&f);
    }
    std::fs::OpenOptions::new().write(true).create_new(true).open(&f).is_ok()
}

/// L'app de la ferme est plus récente que celle posée sur cet iPhone, et son profil le couvre.
pub fn a_mettre_a_jour(udid: &str, option_ipa: Option<&str>) -> bool {
    maj_auto()
        && ipa_wda(option_ipa).is_some_and(|ipa| {
            !deja_celui_de_la_ferme(udid, option_ipa) && profil_ipa(&ipa).is_some_and(|p| verifier_profil(&p, udid, &ipa, SystemTime::now()).is_ok())
        })
}

/// Le WDA installé par cette machine est déjà celui de la ferme : le réinstaller ne changerait rien.
pub fn deja_celui_de_la_ferme(udid: &str, option_ipa: Option<&str>) -> bool {
    let empreinte = ipa_wda(option_ipa).as_deref().and_then(empreinte_ipa);
    empreinte.is_some() && memoire::lire(&format!("wda:{udid}")).as_str() == empreinte.as_deref()
}

/// Avant de lancer WDA : installé depuis le WDA signé s'il manque ; remplacé s'il ne vient pas du WDA signé actuel,
/// sauf si la mise à jour automatique est coupée. `forcer` : mise à jour demandée (réinstallé même à jour).
pub async fn verifier_wda_installe(
    iphone: &scx_device::Iphone,
    provider: &dyn IdeviceProvider,
    bundle: Option<&str>,
    option_ipa: Option<&str>,
    forcer: bool,
    signaler: impl Fn(&str),
) -> Result<()> {
    let udid = iphone.udid.as_str();
    let installes = match iphone.runners_wda().await {
        Ok(l) => l,
        Err(e) => {
            journal(&format!("liste des apps impossible, WDA lancé sans vérifier : {e:#}"));
            return Ok(());
        }
    };
    let present = match bundle {
        Some(b) => installes.iter().any(|x| x == b),
        None => !installes.is_empty(),
    };
    // Installé mais pas depuis le WDA signé actuel (ancien certificat, profil re-généré, installé par la V1) :
    // iOS refuse un WDA dont le certificat a été révoqué dès qu'on le relance. On le remplace avant de lancer.
    let ipa = ipa_wda(option_ipa);
    let empreinte = ipa.as_deref().and_then(empreinte_ipa);
    if present && !forcer {
        let note = memoire::lire(&format!("wda:{udid}"));
        if empreinte.is_none() || note.as_str() == empreinte.as_deref() {
            return Ok(());
        }
        if !maj_auto() {
            journal("WDA pas à jour, gardé : mise à jour automatique coupée sur cette ferme (clic droit → Mettre à jour WDA)");
            return Ok(());
        }
        // une app neuve ne s'ouvre qu'après l'accord du serveur d'Apple : sur une 4G faible il n'arrive pas, et un
        // iPhone qui marchait n'a plus de WDA (Exemple, 2026-12-16)
        if iphone.sur_wifi().await == Some(false) {
            journal("WDA pas à jour, gardé : l'iPhone n'est pas sur un Wi-Fi");
            return Ok(());
        }
    }
    let ipa = ipa.ok_or_else(|| anyhow!(message_absent(udid)))?;
    if let Some(p) = profil_ipa(&ipa) {
        verifier_profil(&p, udid, &ipa, SystemTime::now())?;
    }
    // Ouverte (elle se tient éveillée pour le proxy 4G), iOS n'arrive pas à la fermer pour la remplacer et
    // l'installation ne finit jamais (SE 4E5F60, 2026-12-17) : fermée d'abord, par CoreDevice.
    if present {
        for b in installes.iter().filter(|x| bundle.is_none_or(|b| b == x.as_str())) {
            if let Err(e) = crate::outils::fermer_app(provider, b).await {
                journal(&format!("app de l'iPhone pas fermée avant sa mise à jour : {e:#}"));
            }
        }
    }
    let resultat = if present {
        signaler(if forcer { "mise à jour de WDA…" } else { "WDA de l'iPhone pas signé comme celui de la ferme : remplacement…" });
        // par-dessus l'ancien : refusé, l'ancien reste en place
        let r = idevice::utils::installation::install_package(provider, &ipa, None).await;
        match r {
            Err(e) if faut_desinstaller(&format!("{e} ({e:?})")) => {
                journal(&format!("WDA pas remplaçable sur place ({e}) : désinstallé puis réinstallé"));
                let mut proxy = <idevice::installation_proxy::InstallationProxyClient as idevice::IdeviceService>::connect(provider).await?;
                for b in installes.iter().filter(|x| bundle.is_none_or(|b| b == x.as_str())) {
                    proxy.uninstall(b, None).await.with_context(|| format!("désinstallation de {b}"))?;
                }
                idevice::utils::installation::install_package(provider, &ipa, None).await
            }
            r => r,
        }
    } else {
        signaler(&format!("WDA absent de l'iPhone : installation de {}…", ipa.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
        idevice::utils::installation::install_package(provider, &ipa, None).await
    };
    if let Err(e) = &resultat {
        if present {
            journal("nouveau WDA refusé : l'ancien reste installé");
        }
        let detail = format!("{e} ({e:?})");
        if let Some(m) = message_refus(udid, &detail) {
            bail!(m);
        }
        bail!("installation de WDA : {detail}");
    }
    signaler("WDA installé");
    memoire::ecrire(&format!("wda:{udid}"), json!(empreinte.unwrap_or_default()));
    Ok(())
}

/// Empreinte du WDA signé (FNV-1a 64 bits du fichier) : notée à l'installation, comparée avant chaque lancement.
pub fn empreinte_ipa(ipa: &Path) -> Option<String> {
    let octets = std::fs::read(ipa).ok()?;
    let mut h: u64 = 0xcbf29ce484222325;
    for o in octets {
        h ^= o as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    Some(format!("{h:016x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maj_auto_lue_dans_la_config_de_la_ferme() {
        let d = std::env::temp_dir().join(format!("scx-maj-auto-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("config.json");
        assert!(maj_auto_de(None), "sans ferme : automatique");
        assert!(maj_auto_de(Some(&d.join("absent.json"))));
        std::fs::write(&f, r#"{"repos": 60}"#).unwrap();
        assert!(maj_auto_de(Some(&f)), "réglage absent : automatique");
        std::fs::write(&f, r#"{"wda_maj_auto": false}"#).unwrap();
        assert!(!maj_auto_de(Some(&f)));
        std::fs::write(&f, r#"{"wda_maj_auto": true}"#).unwrap();
        assert!(maj_auto_de(Some(&f)));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn nouveau_wda_refuse_garde_l_ancien() {
        // 0xe8008017 / 0xe8008001 (signature) et 0xe8008015 (profil) : on ne désinstalle pas l'ancien
        assert!(!faut_desinstaller("ApplicationVerificationFailed: Failed to verify code signature : 0xe8008017 (A signed resource has been added)"));
        assert!(!faut_desinstaller("Failed to verify code signature of XCTest.framework : 0xe8008001 (An unknown error has occurred.)"));
        assert!(!faut_desinstaller("0xe8008015 (A valid provisioning profile for this executable was not found.)"));
        assert!(faut_desinstaller("MismatchedApplicationIdentifierEntitlement: Upgrade's application-identifier entitlement string does not match"));
    }

    #[test]
    fn certificat_revoque_explique() {
        let d = "Application verification failed: ... : 0xe8008018 (The identity used to sign the executable is no longer valid.)";
        assert!(message_refus("U", d).unwrap().contains("révoqué"));
    }
    use std::io::Write;
    use std::time::Duration;

    fn provision(appareils: &[&str], tous: bool, fin: &str) -> Vec<u8> {
        let liste: String = appareils.iter().map(|u| format!("<string>{u}</string>")).collect();
        let tous = if tous { "<key>ProvisionsAllDevices</key><true/>" } else { "" };
        // le XML entouré de la signature CMS (octets quelconques), comme dans un vrai profil
        let mut b = vec![0x30, 0x82, 0x1f, 0x00, 0xff];
        b.extend(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict><key>Name</key><string>scx WDA</string>\
             <key>ExpirationDate</key><date>{fin}</date><key>ProvisionedDevices</key><array>{liste}</array>{tous}</dict></plist>"
        ).bytes());
        b.extend([0xa0, 0x82, 0x00]);
        b
    }

    #[test]
    fn profil_lu_au_milieu_de_la_signature() {
        let p = profil_de_mobileprovision(&provision(&["A", "B"], false, "2030-01-02T03:04:05Z")).unwrap();
        assert_eq!(p.appareils, ["A", "B"]);
        assert!(!p.tous);
        assert!(p.fin.unwrap() > SystemTime::now());
        assert!(profil_de_mobileprovision(b"pas un profil").is_none());
    }

    #[test]
    fn profil_dans_une_ipa() {
        let d = std::env::temp_dir().join(format!("scx-ipa-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let ipa = d.join("wda.ipa");
        let mut z = zip::ZipWriter::new(std::fs::File::create(&ipa).unwrap());
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("Payload/WDA.app/Info.plist", o).unwrap();
        z.write_all(b"x").unwrap();
        // un profil plus profond (extension) ne compte pas
        z.start_file("Payload/WDA.app/PlugIns/X.xctest/embedded.mobileprovision", o).unwrap();
        z.write_all(&provision(&["FAUX"], false, "2030-01-01T00:00:00Z")).unwrap();
        z.start_file("Payload/WDA.app/embedded.mobileprovision", o).unwrap();
        z.write_all(&provision(&["UDID-1"], false, "2030-01-01T00:00:00Z")).unwrap();
        z.finish().unwrap();
        assert_eq!(profil_ipa(&ipa).unwrap().appareils, ["UDID-1"]);
        assert!(profil_ipa(&d.join("absent.ipa")).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn iphone_hors_profil_ou_profil_expire() {
        let ipa = Path::new("/x/wda.ipa");
        let maintenant = SystemTime::now();
        let p = profil_de_mobileprovision(&provision(&["A"], false, "2030-01-01T00:00:00Z")).unwrap();
        assert!(verifier_profil(&p, "A", ipa, maintenant).is_ok());
        let e = verifier_profil(&p, "B", ipa, maintenant).unwrap_err().to_string();
        assert!(e.starts_with("Cet iPhone n'est pas signé : son UDID B n'est pas dans le profil de WDA (/x/wda.ipa, 1 iPhones)"), "{e}");
        let tous = Profil { appareils: vec![], tous: true, fin: None };
        assert!(verifier_profil(&tous, "B", ipa, maintenant).is_ok());
        let vieux = profil_de_mobileprovision(&provision(&["A"], false, "2020-03-04T00:00:00Z")).unwrap();
        let e = verifier_profil(&vieux, "A", ipa, maintenant).unwrap_err().to_string();
        assert_eq!(e, "Le profil de signature de WDA a expiré le 04/03/2020 (/x/wda.ipa) : re-signe WDA.");
        assert!(verifier_profil(&vieux, "A", ipa, SystemTime::UNIX_EPOCH + Duration::from_secs(10)).is_ok());
    }

    #[test]
    fn refus_d_ios_reconnu() {
        let m = message_refus("U", "InstallationProxy : ApplicationVerificationFailed (0xe8008015)").unwrap();
        assert!(m.starts_with("iOS refuse WDA sur cet iPhone (U) : il n'est pas dans le profil de signature"));
        assert!(m.ends_with("ApplicationVerificationFailed (0xe8008015)"));
        assert!(message_refus("U", "connexion coupée").is_none());
        assert!(message_absent("U").contains("ios-scrcpy -u U --installer WDA.ipa"));
    }

    /// Sur une machine qui a un vrai WDA signé :
    /// SCX_IPA_ESSAI=~/.local/share/scx/wda.ipa SCX_UDID_ESSAI=UDID cargo test -p scx-session -- --ignored
    #[test]
    #[ignore]
    fn profil_d_un_vrai_wda() {
        let ipa = chemin_maison(&std::env::var("SCX_IPA_ESSAI").expect("SCX_IPA_ESSAI"));
        let udid = std::env::var("SCX_UDID_ESSAI").expect("SCX_UDID_ESSAI");
        let p = profil_ipa(&ipa).expect("profil lisible");
        println!("{} iPhones, fin {:?}", p.appareils.len(), p.fin.map(chrono::DateTime::<chrono::Utc>::from));
        verifier_profil(&p, &udid, &ipa, SystemTime::now()).unwrap();
        assert!(verifier_profil(&p, "00000000-0000000000000000", &ipa, SystemTime::now()).is_err());
    }

    #[test]
    fn ipa_choisie_dans_l_ordre() {
        let d = std::env::temp_dir().join(format!("scx-ipa-choix-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.ipa");
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(ipa_wda(Some(f.to_str().unwrap())), Some(f.clone()));
        let _ = std::fs::remove_dir_all(&d);
    }
}

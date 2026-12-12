//! Signer WDA sans Xcode : la clé et le certificat de scx (créés par « scx apple certificat ») et le profil
//! « scx WDA ». Marche sous Linux, Windows et macOS (bibliothèque apple-codesign).

use anyhow::{Context, Result, anyhow, bail};
use apple_codesign::{BundleSigner, SettingsScope, SigningSettings};
use base64::Engine;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use x509_certificate::CapturedX509Certificate;

#[cfg(test)]
mod essais;

pub struct Identite {
    cle: apple_codesign::cryptography::InMemoryPrivateKey,
    certificat: CapturedX509Certificate,
}

impl Identite {
    /// Lit cle.pem (PKCS#8) et certificat.der dans le dossier de signature de scx.
    pub fn charger(dossier: &Path) -> Result<Identite> {
        let pem = std::fs::read_to_string(dossier.join("cle.pem")).context("clé de signature absente : « scx apple certificat »")?;
        let corps: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
        let der = base64::engine::general_purpose::STANDARD.decode(corps.trim())?;
        let cle = apple_codesign::cryptography::InMemoryPrivateKey::from_pkcs8_der(&der)
            .map_err(|e| anyhow!("clé de signature illisible : {e}"))?;
        let certificat = CapturedX509Certificate::from_der(std::fs::read(dossier.join("certificat.der"))?)
            .map_err(|e| anyhow!("certificat illisible : {e}"))?;
        Ok(Identite { cle, certificat })
    }

    /// Le certificat (DER), tel que les profils d'Apple le listent dans DeveloperCertificates.
    pub fn certificat_der(&self) -> &[u8] {
        self.certificat.constructed_data()
    }
}

/// Le .mobileprovision embarqué dans une IPA (Payload/X.app/embedded.mobileprovision).
pub fn profil_embarque(ipa: &Path) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(ipa).with_context(|| format!("{} illisible", ipa.display()))?)?;
    let nom = archive
        .file_names()
        .find(|n| n.starts_with("Payload/") && n.ends_with(".app/embedded.mobileprovision") && n.matches('/').count() == 2)
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("pas de profil dans {}", ipa.display()))?;
    let mut contenu = Vec::new();
    archive.by_name(&nom)?.read_to_end(&mut contenu)?;
    Ok(contenu)
}

/// Ce profil peut-il signer l'app `identifiant` pour l'iPhone `udid` avec ce certificat ? Err : la raison, en clair.
pub fn profil_convient(profil: &[u8], certificat_der: &[u8], identifiant: &str, udid: &str, maintenant: std::time::SystemTime) -> Result<()> {
    let infos = plist_du_profil(profil)?;
    let nom = infos.get("Name").and_then(|v| v.as_string()).unwrap_or("profil").to_owned();
    if let Some(fin) = infos.get("ExpirationDate").and_then(|v| v.as_date()) {
        if std::time::SystemTime::from(fin) <= maintenant {
            bail!("{nom} : expiré");
        }
    }
    let certificats = infos.get("DeveloperCertificates").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    if !certificats.iter().any(|c| c.as_data() == Some(certificat_der)) {
        bail!("{nom} : fait pour un autre certificat que celui de cette machine");
    }
    let app = infos
        .get("Entitlements")
        .and_then(|e| e.as_dictionary())
        .and_then(|e| e.get("application-identifier"))
        .and_then(|v| v.as_string())
        .unwrap_or("");
    let motif = app.split_once('.').map(|(_, m)| m).unwrap_or("");
    let couvre = match motif.strip_suffix('*') {
        Some(debut) => identifiant.starts_with(debut),
        None => motif == identifiant,
    };
    if !couvre {
        bail!("{nom} : ne couvre pas {identifiant} ({app})");
    }
    let tous = infos.get("ProvisionsAllDevices").and_then(|v| v.as_boolean()).unwrap_or(false);
    let iphones = infos.get("ProvisionedDevices").and_then(|d| d.as_array()).cloned().unwrap_or_default();
    let cle = |u: &str| u.replace('-', "").to_uppercase();
    if !tous && !iphones.iter().any(|u| u.as_string().is_some_and(|u| cle(u) == cle(udid))) {
        bail!("{nom} : cet iPhone n'y est pas inscrit");
    }
    Ok(())
}

/// Le plist (XML) contenu dans un .mobileprovision (enveloppe CMS signée par Apple).
fn plist_du_profil(profil: &[u8]) -> Result<plist::Dictionary> {
    let debut = profil.windows(5).position(|w| w == b"<?xml").ok_or_else(|| anyhow!("profil sans plist"))?;
    let fin = profil.windows(8).rposition(|w| w == b"</plist>").ok_or_else(|| anyhow!("profil coupé"))? + 8;
    let v: plist::Value = plist::from_bytes(&profil[debut..fin])?;
    v.into_dictionary().ok_or_else(|| anyhow!("profil : plist inattendu"))
}

fn dossier_temporaire() -> PathBuf {
    std::env::temp_dir().join(format!("scx-signe-{}-{}", std::process::id(), std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()))
}

fn extraire(ipa: &Path, dest: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(ipa).with_context(|| format!("{} illisible", ipa.display()))?)?;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i)?;
        let Some(chemin) = f.enclosed_name() else { bail!("chemin suspect dans l'IPA") };
        let cible = dest.join(chemin);
        if f.is_dir() {
            std::fs::create_dir_all(&cible)?;
            continue;
        }
        std::fs::create_dir_all(cible.parent().unwrap())?;
        let mut contenu = Vec::new();
        f.read_to_end(&mut contenu)?;
        #[cfg(unix)]
        if f.is_symlink() {
            std::os::unix::fs::symlink(String::from_utf8_lossy(&contenu).as_ref(), &cible)?;
            continue;
        }
        std::fs::write(&cible, &contenu)?;
        #[cfg(unix)]
        if let Some(mode) = f.unix_mode() {
            std::fs::set_permissions(&cible, std::os::unix::fs::PermissionsExt::from_mode(mode & 0o7777))?;
        }
    }
    Ok(())
}

fn compresser(source: &Path, ipa: &Path) -> Result<()> {
    let mut zip = zip::ZipWriter::new(std::fs::File::create(ipa)?);
    let mut pile = vec![source.to_path_buf()];
    let mut fichiers = Vec::new();
    while let Some(d) = pile.pop() {
        for e in std::fs::read_dir(&d)? {
            let e = e?;
            let t = e.file_type()?;
            if t.is_dir() {
                pile.push(e.path());
            }
            fichiers.push((e.path(), t));
        }
    }
    fichiers.sort_by(|a, b| a.0.cmp(&b.0));
    for (chemin, t) in fichiers {
        let nom = chemin.strip_prefix(source)?.to_string_lossy().replace('\\', "/");
        #[cfg(unix)]
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::symlink_metadata(&chemin)?.permissions()) & 0o7777;
        #[cfg(not(unix))]
        let mode = if t.is_dir() { 0o755 } else { 0o644 };
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .unix_permissions(mode);
        if t.is_dir() {
            zip.add_directory(format!("{nom}/"), options)?;
        } else if t.is_symlink() {
            zip.add_symlink(nom, std::fs::read_link(&chemin)?.to_string_lossy(), options)?;
        } else {
            zip.start_file(nom, options)?;
            zip.write_all(&std::fs::read(&chemin)?)?;
        }
    }
    zip.finish()?;
    Ok(())
}

/// Résultat d'une signature.
pub struct Signee {
    pub identifiant: String,
    pub equipe: String,
    pub iphones: usize,
}

/// Re-signe une IPA (ex. WDA) : nouveau profil embarqué, droits tirés du profil, certificat de scx.
pub fn signer_ipa(entree: &Path, sortie: &Path, identite: &Identite, profil: &[u8]) -> Result<Signee> {
    let infos = plist_du_profil(profil)?;
    let equipe = infos
        .get("TeamIdentifier")
        .and_then(|t| t.as_array())
        .and_then(|t| t.first())
        .and_then(|t| t.as_string())
        .ok_or_else(|| anyhow!("profil sans équipe"))?
        .to_owned();
    let iphones = infos.get("ProvisionedDevices").and_then(|d| d.as_array()).map_or(0, |d| d.len());
    let travail = dossier_temporaire();
    let resultat = (|| -> Result<Signee> {
        let source = travail.join("source");
        extraire(entree, &source)?;
        let app = std::fs::read_dir(source.join("Payload"))?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|x| x == "app"))
            .ok_or_else(|| anyhow!("pas d'app dans l'IPA"))?;
        std::fs::write(app.join("embedded.mobileprovision"), profil)?;
        let info: plist::Value = plist::from_file(app.join("Info.plist"))?;
        let identifiant = info
            .as_dictionary()
            .and_then(|d| d.get("CFBundleIdentifier"))
            .and_then(|v| v.as_string())
            .ok_or_else(|| anyhow!("Info.plist sans identifiant"))?
            .to_owned();
        let droits = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>application-identifier</key><string>{equipe}.{identifiant}</string>
<key>com.apple.developer.team-identifier</key><string>{equipe}</string>
<key>get-task-allow</key><true/>
<key>keychain-access-groups</key><array><string>{equipe}.*</string></array>
</dict></plist>"#
        );
        let mut reglages = SigningSettings::default();
        reglages.set_signing_key(&identite.cle, identite.certificat.clone());
        reglages.chain_apple_certificates();
        reglages.set_team_id_from_signing_certificate();
        reglages.set_entitlements_xml(SettingsScope::Main, droits)?;
        let signe = travail.join("signe");
        let destination = signe.join("Payload").join(app.file_name().unwrap());
        std::fs::create_dir_all(destination.parent().unwrap())?;
        // Les frameworks et le .xctest sont des bundles à part : chacun signé comme tel (Info.plist lié,
        // ressources scellées), sinon iOS refuse l'installation.
        let mut signataire = BundleSigner::new_from_path(&app)?;
        signataire.collect_nested_bundles()?;
        signataire.write_signed_bundle(&destination, &reglages)?;
        compresser(&signe, sortie)?;
        Ok(Signee { identifiant, equipe: equipe.clone(), iphones })
    })();
    let _ = std::fs::remove_dir_all(&travail);
    resultat
}

/// Les UDID du profil embarqué dans une IPA (les iPhones sur lesquels elle s'installe).
pub fn iphones_du_profil_ipa(ipa: &Path) -> Result<Vec<String>> {
    let infos = plist_du_profil(&profil_embarque(ipa)?)?;
    Ok(infos
        .get("ProvisionedDevices")
        .and_then(|d| d.as_array())
        .map(|d| d.iter().filter_map(|u| u.as_string().map(str::to_owned)).collect())
        .unwrap_or_default())
}
